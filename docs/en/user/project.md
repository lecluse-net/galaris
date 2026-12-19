<p align="right"><a href="../../fr/user/project.md">Français</a> · <strong>English</strong></p>

# Project management

In **Act → Project management**, the cards show the projects you can access,
their descriptions and sharing settings. Select **New project** to create a project
or select a card to open its tasks.

Switch projects using the selector to the left of the **List**, **Kanban** and **Gantt** tabs.
On mobile, the selector appears above the tabs. Reloading the browser tab keeps your choice.
Signing in again or losing access to the project brings you back to the cards.
**Projects** opens the cards without clearing your selection. **All projects** shows
tasks from all accessible projects. The pencil opens the current project.

Each task must belong to a project. Select **New task**, check the suggested project and enter **Prepare a workshop**.
Subtasks default to their parent’s project. You can choose another writable project.
Moving a task to another project leaves its subtasks in their own projects.
By default, the new task is assigned to you with normal priority and New status.
Choose a user or agent in **Assigned to**. On a saved task, the owner can transfer
the assignment. The transfer takes effect immediately. Open it again
from **My tasks** on the home page or use its number in a URL such as `/project/4517`.
Subtasks use the same form and keep their numbers when moved.

Choose the **List**, **Kanban** or **Gantt** tab. Tasks open in a large dialog that
fills the screen on mobile. With write access, you can edit the title, properties and
description immediately, then select **Save**.
Open a subtask and close it to return to its parent.
Close the task to return to your filtered view.

## Filter tasks

Choose a project or **All projects**. On mobile, expand **Filters**.
In **Search tasks**, enter part of the title or the exact task number without
`#`. Title searches are case-insensitive.

To plan your week, turn on **My tasks** and choose Friday in **Due on or before**.
The results include tasks due on Friday or earlier, including overdue tasks.
Tasks without a due date are excluded. You can combine these filters with status,
priority, type, category and topic. To see another person’s or an agent’s work,
turn off **My tasks** and use **Assigned to**. **Clear filters** keeps the selected project.

## Link a task to a topic

If you have access to topics, select **No topic** in the task header and choose
a topic. Save the task if you are creating it. On an existing task, the change
takes effect immediately and requires write access. To replace or remove the topic,
select its name and choose another topic or clear the selection. To find related
tasks across projects, select **All projects** and use the **Topic** filter.

## Collaborate on a task

Owners use **Sharing** in the project dialog to grant users, agents and teams access
to all tasks in the project. Assignment and parent links grant no access.

In the title bar, search by title or enter a task number with or without `#` and press
Enter. The selected task replaces the open task in the dialog.

In **Notes**, enter a comment and select **Post**. Task readers see each
message with its author and date.

The right panel groups **Notes**, **History**, **Execution** and **Conversation**.
**Notes** opens by default. On mobile, select **Task activity** in the title bar to access the tabs.

To talk to an agent, select **Conversation** and choose or start
a conversation. The list and the **+** button only offer agents who can read the task.
Reopening the panel restores your last conversation for this task if it is still available.
Save changes before asking the agent to review them. By default, the
message includes a reference to the open task. The agent can only read tasks it has
access to. With the necessary permissions, the agent can use permitted tools to
update the description or post a comment. Approval rules still apply. Only comments
posted on the task appear in **Notes**.

Readers with comment permission can reply. In **Attachments**, drop a file or select
**Upload**. Task readers can access uploaded files. In **Notes**, files are sent with
the comment when you post it. Links to existing resources retain the permissions of
their source service.

Select **Time spent** above the description to log time. Enter hours by
default or switch to minutes or days. One day equals 8 hours. Check the conversion to minutes,
date and comment before saving. Use the first row to log time. Entries appear by work date, newest first.
In **History**, expand a row to inspect the creation or a later change. The journal records
description changes without retaining previous text. If a change conflicts with a more
recent edit, read the task again before making another change.

## Configure task settings

In **Preferences → Project management**, choose **Trackers**, **Categories** or **Statuses**.
Select **Add entry**, enter the code and label in the dialog and select **Save**.
You can also select **New category** in the category list on a task. Enter a label and
select the folder to choose an icon. You can edit the suggested code before saving.
The new category is selected on the task.
New entries appear at the end of the list. Select a row to edit it.
Drag the handle on the left of a row or focus it and use the up and down arrow keys.
The order is saved as soon as you move an entry.
This page requires access to tasks and permission to configure the project.

To remove a value from the available choices, open its row, turn on **Archive**
and save. Tasks that already use the value keep it. To make it available again,
turn off **Archive** and save. Default values and built-in statuses are protected.

## Track a branch

On a task without subtasks, choose a **Status** or move the **Progress** slider.
Changes are saved immediately. At 100%, the task moves to **Done**.
An administrator can add a custom status such as **Under review**. A leaf retains
this label in the **In progress** column of Kanban. Progress can range from 0 to 99%.
An archived value remains visible on tasks that already use it.

Select a branch and switch between List, Kanban and Gantt. In Kanban, use the card menu
with the keyboard to change a leaf’s status. From this menu or the task dialog, its owner
can go directly from **New** to **Closed** (100%) and back to **New** (0%).
The **Reopen** button returns it to **Done**. Parents follow the states of their active children. Each leaf has equal weight,
so two completed leaves and one at 40% give 80% even at different depths.

Use **Blocks** to flag an obstacle and **Precedes** to indicate order. A due date alone
appears as a milestone in Gantt. If the next task starts too early, adjust its dates on
the task form. Adding a relationship leaves the dates unchanged.

## Delete a project

Archived tasks disappear from task lists and no longer count toward branch progress.
They still belong to the project and prevent deletion. Filters or access restrictions
can also make a task list appear empty.

If you can manage the project, select the pencil to open its details, select the
trash icon and check the project name before confirming **Delete**. The project
must be empty. To keep its tasks in another project, change the project on each
task and check its subtasks separately.

## Find a task and read its report

In **Files → Galaris**, open **Projects** or **Tasks**. Each task shows its
project name followed by its title. Copy the link from the project card
(`galaris://project/12`) or task details (`galaris://task/4517`). You can also
select the object in the attachment picker to insert its card in a document,
a chat or a task.

The web links `/project?project_id=12` and `/project/4517` open the project and
task respectively. A reference grants no access. If access is revoked, the
card shows that the object is unavailable.

The **Execution** tab lists linked [work items](work.md), logged time, measured runtime and inference costs.
Check for missing evidence or estimates. Totals depend on your access to work items.
Successful agent execution never closes the task. Goals keep their own cycles.
