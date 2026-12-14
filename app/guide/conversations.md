# Conversations

Open an agent from the sidebar to talk with it. **New conversation** starts a separate thread. The conversation title opens the menu: **Find messages**, **Search chat history** (earlier sessions), **Workspace files**, Show or hide the panel, Edit profile, Routines, Workflows and Export template. In a project section the menu also has Section settings, Section memory and History summary.

## Composer

- Type a message or attach up to 4 files of 10 MiB each. Select **Send message** or press Enter to send. Shift+Enter starts a new line.
- Set up dictation in [[settings.voice]], then select the microphone to **Dictate** for up to five minutes. Stop recording to add the words to your draft. You can edit the text before sending. The audio stays out of the message.
- When the message box is empty, select the waveform to **Talk to your agent**. If you haven't set up live conversations, select **Open Voice settings**, add your OpenAI API key and enable **GPT-Live**. The microphone starts only after you confirm the call. Spoken requests use the agent's usual tools and permissions. Ending the call stops the microphone and leaves submitted work running.
- `/goal <target>` opens **Start goal**: the agent keeps working until a judge model finds the target met, or until a limit is reached. Limits are max turns, max minutes and a token budget. A goal chip shows Working, Judging, Met or the limit reached, and has **Stop**.
- `/loop <interval> <prompt>` (1m to 365d) opens **Schedule loop**, with max runs and an end date. It creates a routine.
- While the agent works, the empty composer shows **Stop**. Type a follow-up and press Enter to queue it. If the provider supports steering, select **Steer** or press Ctrl/Cmd+Enter to add it to the current reply.
- You can reorder, edit or remove queued messages. **Send now** adds a queued message to the current reply when the provider supports steering. Otherwise it stops the reply and sends.

## Replies

- Reply actions: copy, **Fork from here**, **Listen** (needs **Read aloud** in [[settings.general]]) and **Restore to before this turn**. Restore returns workspace files to that turn's checkpoint and leaves the Git HEAD and index unchanged. A checkpoint leaves out ignored files, files that keep changing while it is saved, files over 16 MiB that Git does not hold yet, and names it cannot write back; the turn says which, and Restore leaves those files as they are. When no checkpoint can be saved, the turn still runs and says so.
- On a running or failed turn: Retry or Resume, Change model, Pause, Cancel task, and **Resume or reassign** to another agent.
- Cards in the reply: questions with **Answer**, and forms with **Skip form** (15-minute limit). App action approvals offer **Allow once**, **Always allow for this agent** or **Don't allow**. Command approvals for coding providers are remembered per agent and command prefix. Email drafts have **Approve draft**. A **Waiting for event** card shows the event URL and signing secret.
- Agents can reply with charts, tables, diagrams, forms and interactive pages. These render above the written reply.

## Conversation panel

Toggle it with Ctrl/Cmd+Shift+B. Tabs:

- **Chats**: the main chat and side conversations, with **Show archived**, Rename, Archive, Restore and Delete. Stop unfinished turns before deleting a chat. In a project section this tab lists members.
- **Files**: conversation files to open, download, delete or attach. **Transcribe** works on audio up to 10 MiB when a transcription provider is configured. **Source control** shows changed files and diffs. **Preview artifacts** lists HTML artifacts.
- **Computer**: turn the agent's computer on and watch it live. **Take control** pauses the agent's computer tools until **Hand back**. The tab also has clipboard paste and copy, Open URL, Pop out, Reconnect and Stop computer. **Enter value** fills a secret through a secure form.
- **Run**: steps, goal judge turns, provider calls with tokens, and engine errors.

## Remote agents

Agents on a paired machine appear under that machine in the sidebar. Their conversations are text only. Only the user's message is shared, and the agent keeps that machine's approval rules. That machine must allow **Incoming messages** for this one.
