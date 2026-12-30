---
name: barwren-long-task-progress
description: Shows a small progress card on the user's desktop for a long job. Use when you are about to start a command that will probably take longer than 20 seconds (render, build, full test run, large download, install, migration, training), or your own multi-step work that takes minutes. Not for short commands.
---

# Progress cards for long jobs

Long command: start it through BarWren.

    barwren run --title "Render intro video" -- npx hyperframes render

- Output and exit code pass through unchanged. Send no further updates.
- If the progress in the output has an unusual format, use `--pattern`. See `barwren run --help`.

Your own multi-step work: use the BarWren MCP tools.

1. Call `start_task` with the number of steps as `total`.
2. Call `update_task` at each step.
3. Call `finish_task` at the end. If the work failed, set `success` to false.

Rules:

- Do not make a card for a short command.
- Write a title of 2-5 words that describes the job.
- Never put secrets in a title, step or message.
- If BarWren is missing or reports an error, continue the real work. Run the command without it.
