"""Credential-free installed-plugin test using a scripted local model, not live inference.

Usage: python3 tests/installed_workbench.py /absolute/mimir /absolute/package [output-root]
"""
import concurrent.futures
import http.server
import json
import os
from pathlib import Path
import re
import shutil
import socket
import shlex
import subprocess
import sys
import threading
import time

binary = Path(sys.argv[1]).resolve()
package = Path(sys.argv[2]).resolve()
root = Path(sys.argv[3] if len(sys.argv)>3 else '/tmp/unsloth-installed-'+str(os.getpid())).resolve()
mode = sys.argv[4] if len(sys.argv)>4 else 'complete'
root.mkdir(parents=True, exist_ok=False)
repo = root / 'repository'
repo.mkdir()
agent = root / 'agent'
agent.mkdir()
work = root / 'work'
subprocess.run(['git','init','-q',str(repo)],check=True)
for key,value in [('user.name','Workbench test'),('user.email','test@example.invalid')]:
    subprocess.run(['git','-C',str(repo),'config',key,value],check=True)
(repo/'test.txt').write_text('fixture\n')
subprocess.run(['git','-C',str(repo),'add','test.txt'],check=True)
subprocess.run(['git','-C',str(repo),'commit','-qm','fixture'],check=True)
sha = subprocess.check_output(['git','-C',str(repo),'rev-parse','HEAD'],text=True).strip()
shutil.copytree(package,agent/'plugins/dev.mimir.unsloth')

with socket.socket() as probe:
    probe.bind(("127.0.0.1",0))
    environment_port=probe.getsockname()[1]

errors=[]
results=[]
completed=threading.Event()
completed_tasks=set()
worker_seen=threading.Event()
checkpoint_sessions={}
resumed_tasks=set()

def string_content(m):
    c=m.get('content','')
    return c if isinstance(c,str) else json.dumps(c)

def sse(delta,reason):
    return ''.join('data: '+json.dumps(v)+'\n\n' for v in [
        {'choices':[{'index':0,'delta':delta,'finish_reason':None}]},
        {'choices':[{'index':0,'delta':{},'finish_reason':reason}]}])+'data: [DONE]\n\n'

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self,*_): pass
    def do_POST(self):
        body=json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        messages=body['messages']
        text='\n'.join(string_content(m) for m in messages)
        is_worker='WORKBENCH TASK ' in text
        tools=[m for m in messages if m['role']=='tool']
        results.extend([string_content(t) for t in tools[-1:]])
        request=None
        response='Fixture finished'
        try:
            if mode == 'routing':
                assert self.path.startswith('/worker/' if is_worker else '/v1/'), self.path
                assert body['model'] == ('worker-model' if is_worker else 'offline'), body['model']
            if is_worker:
                worker_seen.set()
                task_id=re.search(r'WORKBENCH TASK ([\w-]+)',text).group(1)
                evidence_root=work/task_id
                # Typed skill activation can contribute tool messages; count our own calls only.
                called=[c['function']['name'] for m in messages if m['role']=='assistant' for c in m.get('tool_calls',[])]
                args=[json.loads(c['function']['arguments']) for m in messages if m['role']=='assistant' for c in m.get('tool_calls',[])]
                attempted = [a.get('action') for a in args]
                forbidden = ['create', 'start', 'resume']
                if mode == 'routing' and args and args[-1].get('action') in forbidden:
                    assert 'Workbench workers cannot' in string_content(tools[-1]), string_content(tools[-1])
                if mode == 'routing' and not all(a in attempted for a in forbidden):
                    action = next(a for a in forbidden if a not in attempted)
                    request = ('unsloth_task', {'action':action, 'spec':{'objective':'Forbidden nested task','repository':str(repo),'stop_at':'investigation','checks':[{'id':'code','assertion':'test','kind':'code_test'}]}} if action=='create' else {'action':action,'id':task_id})
                elif mode in ('environment','checkpoint') and not any(a.get('action')=='reserve' for a in args):
                    request=('unsloth_environment',{'action':'reserve','id':task_id,'name':'http','port':environment_port})
                elif mode in ('environment','checkpoint') and not any(a.get('action')=='launch' for a in args):
                    request=('unsloth_environment',{'action':'launch','id':task_id,'name':'http','argv':[sys.executable,'-m','http.server',str(environment_port),'--bind','127.0.0.1']})
                elif mode in ('environment','checkpoint') and 'shell' not in called:
                    code='import urllib.request,time,pathlib\nfor attempt in range(50):\n try:\n  body=urllib.request.urlopen("http://127.0.0.1:'+str(environment_port)+'/",timeout=1).read();break\n except OSError: time.sleep(.1)\nelse: raise RuntimeError("server did not become healthy")\npathlib.Path('+repr(str(evidence_root/'artifacts/proof.json'))+').write_bytes(body)'
                    request=('shell',{'command':shlex.join([sys.executable,'-c',code])})
                elif mode == 'environment' and any(a.get('action')=='evidence' for a in args) and not any(a.get('action')=='stop' for a in args):
                    request=('unsloth_environment',{'action':'stop','id':task_id,'name':'http'})
                elif mode == 'cancel':
                    request=('shell',{'command':'sleep 90','yield_time_ms':1000})
                elif 'shell' not in called:
                    command=f"printf '%s' '{{\"assertion\":\"fixture passes\"}}' > '{evidence_root}/artifacts/proof.json'"
                    request=('shell',{'command':command})
                elif not any('"action":"evidence"' in c['function']['arguments'].replace(' ','') for m in messages if m['role']=='assistant' for c in m.get('tool_calls',[])):
                    request=('unsloth_task',{'action':'evidence','id':task_id,'evidence':{'check':'code','status':'passed','kind':'code_test','revision':sha,'base_revision':sha,'environment':'offline fixture','command_or_run':'printf fixture report','observation':'Deterministic fixture report exists','artifacts':[str(evidence_root/'artifacts/proof.json')]}})
                elif mode == 'checkpoint' and not any(a.get('action')=='checkpoint' for a in args):
                    request=('unsloth_task',{'action':'checkpoint','id':task_id,'summary':'Fork review complete','next_action':'Coordinator releases live validation'})
                elif mode == 'checkpoint' and task_id not in resumed_tasks:
                    response='Checkpoint handoff; waiting for coordinator'
                elif not any('"action":"finish"' in c['function']['arguments'].replace(' ','') for m in messages if m['role']=='assistant' for c in m.get('tool_calls',[])):
                    if mode == 'checkpoint':
                        assert 'ACCEPTANCE_PHASE_RELEASED: finish with current evidence' in text, 'Resume instructions missing from worker request'
                    request=('unsloth_task',{'action':'finish','id':task_id,'summary':'Offline worker completed its evidence handoff'})
            elif not tools:
                assert any(t['function']['name']=='unsloth_task' for t in body.get('tools',[])), 'workbench tools missing'
                request=('unsloth_task',{'action':'create','spec':{'objective':'Offline fixture validation','repository':str(repo),'stop_at':'investigation','checks':[{'id':'code','assertion':'Fixture report exists','kind':'code_test'}]}})
                if mode == 'routing':
                    request[1]['spec'].update(provider='worker',model='worker-model',reasoning='off')
            else:
                created=next((json.loads(string_content(t)) for t in tools if '"spec"' in string_content(t) and '"id"' in string_content(t) and '"state": "created"' in string_content(t)),None)
                if created is None:
                    raise AssertionError('Task creation failed: '+string_content(tools[-1])[:1600])
                task_id=created['id']
                calls=[c for m in messages if m['role']=='assistant' for c in m.get('tool_calls',[])]
                if not any('"action":"start"' in c['function']['arguments'].replace(' ','') for c in calls):
                    request=('unsloth_task',{'action':'start','id':task_id})
                else:
                    latest=json.loads(string_content(tools[-1]))
                    task=latest.get('task',{})
                    if mode=='checkpoint' and task.get('state')=='waiting' and task.get('owner') is None:
                        assert latest.get('resources') == [], latest
                        assert task['checkpoint']['next_action']=='Coordinator releases live validation',task
                        checkpoint_sessions[task_id]=task['session']
                        resumed_tasks.add(task_id)
                        request=('unsloth_task',{'action':'resume','id':task_id,'message':'ACCEPTANCE_PHASE_RELEASED: finish with current evidence'})
                    elif mode=='cancel' and worker_seen.is_set() and not any('"action":"cancel"' in c['function']['arguments'].replace(' ','') for c in calls):
                        request=('unsloth_task',{'action':'cancel','id':task_id})
                    elif task.get('state')==('cancelled' if mode=='cancel' else 'completed') and task.get('owner') is None:
                        if mode=='checkpoint':
                            assert task_id in resumed_tasks and task['session']==checkpoint_sessions[task_id], task
                            assert task['attempt']==2, task
                        completed_tasks.add(task_id)
                        completed.set()
                    elif task.get('state') in ('needs_attention','interrupted') or (mode!='cancel' and task.get('state')=='cancelled'):
                        raise AssertionError(json.dumps(task))
                    elif len(calls)>50:
                        raise AssertionError('Task did not complete within fixture bound: '+json.dumps(latest))
                    else:
                        time.sleep(.3)
                        request=('unsloth_task',{'action':'inspect','id':task_id})
        except Exception as e:
            errors.append(str(e));response='Fixture failed: '+str(e)
        if request:
            name,args=request
            delta={'tool_calls':[{'index':0,'id':'call_'+str(len(tools)),'type':'function','function':{'name':name,'arguments':json.dumps(args)}}]}
            data=sse(delta,'tool_calls')
        else:
            data=sse({'content':response},'stop')
        encoded=data.encode()
        self.send_response(200);self.send_header('Content-Type','text/event-stream');self.send_header('Content-Length',str(len(encoded)));self.end_headers()
        self.wfile.write(encoded)

server=http.server.ThreadingHTTPServer(('127.0.0.1',0),Handler)
threading.Thread(target=server.serve_forever,daemon=True).start()
(agent/'settings.json').write_text(json.dumps({'defaultProvider':'fixture','defaultModel':'offline','classifier':{'provider':'missing','model':'missing'},'defaultProjectTrust':'always','plugins':{'dev.mimir.unsloth':{'config':{'workbench_root':str(work),'python':sys.executable}}}}))
(agent/'models.json').write_text(json.dumps({'providers':{'fixture':{'name':'Offline fixture','baseUrl':f'http://127.0.0.1:{server.server_port}/v1','api':'openai-chat-completions','auth':'none','models':{'offline':{'name':'offline','limit':{'context':128000},'input':['text']}}}}}))
if mode == 'routing':
    models=json.loads((agent/'models.json').read_text())
    models['providers']['worker']={'name':'Worker fixture','baseUrl':f'http://127.0.0.1:{server.server_port}/worker/v1','api':'openai-chat-completions','auth':'none','models':{'worker-model':{'name':'Worker model','limit':{'context':128000},'input':['text']}}}
    (agent/'models.json').write_text(json.dumps(models))
env=dict(os.environ,MIMIR_CODING_AGENT_DIR=str(agent),MIMIR_DISABLE_MODELS_FETCH='1')
# A private home keeps session transcripts and global skills isolated too.
env['HOME']=str(root/'home');Path(env['HOME']).mkdir()
try:
    def run(_):
        return subprocess.run([str(binary),'run','--approve','--mode','build','--run-timeout-seconds','120','--output','jsonl','Exercise the offline workbench fixture'],cwd=repo,env=env,text=True,capture_output=True,timeout=150)
    with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
        runs=list(pool.map(run,range(2 if mode=='parallel' else 1)))
    (root/'stdout.jsonl').write_text('\n'.join(p.stdout for p in runs));(root/'stderr.txt').write_text('\n'.join(p.stderr for p in runs))
    (root/'tool-results.json').write_text(json.dumps(results,indent=2))
    for p in runs:
        assert p.returncode==0,(p.returncode,p.stderr[-2000:])
    assert len(completed_tasks)==len(runs), (completed_tasks,errors)
    assert not errors,errors
    assert worker_seen.is_set(),'No task conversation reached the provider'
    assert completed.is_set(),'Task did not persist a completed, released handoff'
    print(json.dumps({'passed':True,'root':str(root),'worker_conversation':True,'durable_handoff':True,'mode':mode}))
finally:
    server.shutdown()
