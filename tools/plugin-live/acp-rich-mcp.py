#!/usr/bin/env python3
"""Local stdio MCP content fixture. Real Mimir adapts these results to ACP.

No renderer events, network resources, credentials or arbitrary delays.
"""
import base64
import json
import struct
import sys
import zlib


def png():
    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', 48, 24, 8, 2, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress((b'\0' + b'\x31\xb0\x8b' * 48) * 24)) + chunk(b'IEND', b''))


def send(value):
    print(json.dumps(value), flush=True)


for raw in sys.stdin:
    message = json.loads(raw)
    request = message.get('id')
    if request is None:
        continue
    method = message.get('method')
    if method == 'initialize':
        result = {'protocolVersion': '2025-06-18', 'capabilities': {'tools': {}},
                  'serverInfo': {'name': 'evidence-rich-mcp', 'version': '1.0.0'}}
    elif method == 'tools/list':
        result = {'tools': [{'name': 'rich_fixture', 'description': 'Returns a colored PNG and resource evidence.',
                            'inputSchema': {'type': 'object', 'properties': {}, 'additionalProperties': False}}]}
    elif method == 'tools/call':
        token = message.get('params', {}).get('_meta', {}).get('progressToken')
        if token is not None:
            send({'jsonrpc': '2.0', 'method': 'notifications/progress', 'params': {
                'progressToken': token, 'progress': 1, 'total': 2, 'message': 'Preparing fixture resources'}})
        result = {'content': [
            {'type': 'text', 'text': 'Rich fixture: text, green image, linked and embedded resources.'},
            {'type': 'image', 'data': base64.b64encode(png()).decode(), 'mimeType': 'image/png'},
            {'type': 'resource_link', 'uri': 'evidence://linked/report', 'name': 'Linked fixture report', 'mimeType': 'text/plain'},
            {'type': 'resource', 'resource': {'uri': 'evidence://embedded/report', 'mimeType': 'text/markdown',
                                             'text': '# Fixture resource\nEmbedded evidence stays inspectable.'}}
        ], 'isError': False}
    elif method == 'ping':
        result = {}
    else:
        send({'jsonrpc': '2.0', 'id': request, 'error': {'code': -32601, 'message': 'method not found'}})
        continue
    send({'jsonrpc': '2.0', 'id': request, 'result': result})
