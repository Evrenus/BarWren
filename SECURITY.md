# Security

## Report a problem

Use [private vulnerability reporting](https://github.com/Evrenus/BarWren/security/advisories/new) on GitHub. Please do not open a public issue.

Describe what an attacker can do, how to reproduce it, and which version you use. This is a small open source project, so there is no guaranteed response time.

## Supported versions

Only the latest release gets security fixes.

## Threat model

The app receives messages from the `barwren` command through a Windows named pipe. There is no network port.

**Refused**

- Other users: the pipe allows only the user who runs the app.
- Remote clients: the pipe rejects them.
- Processes with low integrity, such as sandboxed browser processes.
- A pipe that another user or a low-integrity process has created: the command checks the owner and the integrity level of the pipe before it sends anything.

**Allowed, but not trusted**

Any normal program of the same user can connect and create cards. Windows does not separate such programs from each other. The app therefore checks every message:

- Size, text lengths, numbers, number of cards, number of connections and message rate are limited.
- Control characters and characters that hide or reorder text are removed. Text is always shown as text, never as markup.
- A card from `barwren run` or from the MCP server can be changed only through the connection that created it. A card from `barwren start` can be changed by every normal program of the user.

The window that shows the cards loads only the built-in page and can call four functions of the app: subscribe to the cards, hide a card, set its height, and start dragging.

**Out of scope**

- Another user in the same Windows session who takes the name of the pipe first. BarWren then shows an error and does not start. No data is sent to that user.
- A program that already runs as your user with normal rights. It can do more harm without BarWren.
- What a job does. `barwren run` starts the command that it gets, with your rights. It is not a sandbox.
- Secrets that you or an agent put in a title, step or message.

## Downloads

Releases are not code-signed. Compare the SHA-256 hash of a download with `SHA256SUMS.txt`, as the [README](README.md#the-windows-warning) describes.
