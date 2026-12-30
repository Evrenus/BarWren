---
name: barwren-long-task-progress
description: Shows a small progress card on the user's desktop for a long job. Use when you are about to start a command that will probably take longer than 20 seconds (render, build, full test run, large download, install, migration, training), or your own multi-step work that takes minutes. Not for short commands.
---

# Progress cards for long jobs

Use the BarWren MCP tools for long commands and for your own multi-step work.

1. Call `start_task` before the job. If you know the number of steps, set `total`.
2. For multi-step work, call `update_task` at each step.
3. Call `finish_task` after the job. If the job failed, set `success` to false.

Only when a command already runs outside the sandbox, you can start it through BarWren instead. Then use no MCP tools for it:

    barwren run --title "Render intro video" -- npx hyperframes render

- Output and exit code pass through unchanged.
- If the progress in the output has an unusual format, use `--pattern`. See `barwren run --help`.

Rules:

- Do not make a card for a short command.
- Write a title of 2-5 words that describes the job.
- Never put secrets in a title, step or message.
- Never ask for more permissions or a weaker sandbox because of BarWren.
- If BarWren is missing or reports an error, continue the real work. Run the command without it.
