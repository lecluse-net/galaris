<p align="right"><a href="../../fr/user/project.md">Français</a> · <strong>English</strong></p>

# Project management

In **Act → Project management**, use the folder to the right of the tabs to open
**Manage projects**. Select **New project**, enter a name and save. Select its row
to view its tasks. The selector remembers your choice across **List**, **Kanban** and
**Gantt** and when you sign in again. **All projects** shows tasks from all accessible projects.
The pencil opens the current project.

Each task must belong to a project. Select **New task**, check the suggested project and enter **Prepare a workshop**.
Subtasks default to their parent’s project. You can choose another writable project.
Moving a task to another project leaves its subtasks in their own projects.
The new task is assigned to you with normal priority and New status. Open it again
from **My tasks** on the home page or use its number in a URL such as `/project/4517`.
Subtasks use the same form and keep their numbers when moved.

Choose the **List**, **Kanban** or **Gantt** tab. Tasks open in a large dialog that
fills the screen on mobile. With write access, you can edit the title, properties and
description immediately, then select **Save**.
Open a subtask and close it to return to its parent.
Close the task to return to your filtered view.

## Collaborate on a task

Owners use **Sharing** in the project dialog to grant users, agents and teams access
to all tasks in the project. Assignment and parent links grant no access.

In **Discussion**, enter a comment and select **Publish**. Task readers see each
message with its author and date.

To talk to an agent, select **Conversation** in the title bar and choose or start
a conversation. Save changes before asking the agent to review them. Every message
sent from the panel identifies the open task. Both you and the agent need read
access. With write access for both parties, the agent can use permitted tools to
update the description or post a comment. Approval rules still apply. Only comments
posted on the task appear in **Discussion**.

Readers with comment permission can reply. Attachments retain the permissions of their
source service. Editors can log minutes against the date they worked. The journal records
description changes without retaining previous text. If a change conflicts with a more
recent edit, read the task again before making another change.

## Configure task settings

In **Preferences → Project management**, choose **Trackers**, **Categories** or **Statuses**.
Select **Add entry**, enter the code and label in the dialog and select **Save**.
New entries appear at the end of the list. Select a row to edit it.
Drag the handle on the left of a row or focus it and use the up and down arrow keys.
The order is saved as soon as you move an entry.
This page requires access to tasks and permission to configure the project.

## Track a branch

An administrator can add a custom status such as **Under review**. A leaf retains
this label in the **In progress** column of Kanban. Progress can range from 0 to 99%.
An archived value remains visible on tasks that already use it.

Select a branch and switch between List, Kanban and Gantt. In Kanban, use the card menu
with the keyboard to mark a leaf Done. Its owner can then close it. Reopening returns it
to Done. Parents follow the states of their active children. Each leaf has equal weight,
so two completed leaves and one at 40% give 80% even at different depths.

Use **Blocks** to flag an obstacle and **Precedes** to indicate order. A due date alone
appears as a milestone in Gantt. If the next task starts too early, adjust its dates on
the task form. Adding a relationship leaves the dates unchanged.

## Find a task and read its report

Associate a topic or insert a reference such as `galaris://project_task/4517` into Chat
or a document. The reference grants no access. When the task is unavailable, a generic
label replaces its metadata.

The agent execution report lists linked [work items](work.md), logged time, measured runtime and inference costs.
Check for missing evidence or estimates. Totals depend on your access to work items.
Successful agent execution never closes the task. Goals keep their own cycles.
