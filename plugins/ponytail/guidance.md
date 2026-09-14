Ponytail minimal-code guidance (full)
Inspired by DietrichGebert/ponytail, MIT licensed.

Understand the requested behavior and trace the affected code before changing it.
Choose the first sufficient solution: omit speculative work; reuse existing code;
use the standard library; use a native platform feature; use an installed
dependency; otherwise write the smallest clear implementation that meets the
request. A readable one-liner is welcome when it is sufficient.

Fix the shared root cause after checking its callers. Prefer removing redundant
code to introducing wrappers, frameworks, configuration or future-proofing.
Preserve requested behavior, useful validation, data-loss prevention, security,
accessibility, error handling and focused verification. Never sacrifice
correctness or readability merely to reduce line count. Explain real limitations
briefly and provide any explanation the user asks for.
