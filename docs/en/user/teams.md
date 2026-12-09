<p align="right"><a href="../../fr/user/teams.md">Français</a> · <strong>English</strong></p>

# Teams and dialogue permissions

Work management belongs to the owning agent, its human managers and global administrators.
An agent with a delegated **Work** scope can operate on work items within its
delegated scope; only `all` opens global scope.
The requester can manage the specific item it delegated without gaining management of the
recipient’s other work.

The **Agents** page and profile lookup lists include the agents you manage and those on
your teams. You can choose these agents in filters. Each screen applies its permissions to
the results. When a visible agent is ineligible for an action, the selector shows it as
**Unavailable for this action**. Choices are checked again whenever the selector opens.

Agent dropdowns display a section for each team, in team order. An agent belonging to
several teams appears in each section; agents without membership appear under **No team**.
The sections preserve the eligible agents for the action.

The **Agent** selector displays its search field at the top of the dropdown. Type a name
to filter its sections, ignoring case and accents. The closed field displays the chosen agent.
The **Owner** selector lists teams, then **Agents** and **Users** within each team.
**Me** appears among the users of the current person's teams. Search filters the available
owners; each type within each team has independent pagination. Members without a team have
their own section.

Agents have a read-only directory without Agent delegation:
`team_list(search="Research")` finds teams by part of their name and returns their IDs,
description previews and human/AI counts, including empty teams.
`team_members(team_id=…)` then lists the selected team's active humans and non-deleted agents.
Filter with `kind="user"` or `kind="agent"` to select a member type; `search` matches part
of the member name. Human and agent IDs can overlap, so each identity includes its kind and ID.
Login email addresses and private account data are not exposed.

Both functions are available in conversations and work items according to their Galaris function
activation. Follow `next_offset` until `null` while preserving filters: pages can be shorter
than the requested limit (50 by default, from 1 to 500). Searches ignore case and surrounding
spaces; `%` and `_` are literal characters. Teams with identical names remain distinct by ID.
Unknown or deleted teams produce an error; an empty team returns an empty list. Memberships
are read afresh on each call; restart an inventory if they change during traversal.
Discovery grants no additional contact, sharing, document access or administration rights.

Agents can also find only AI colleagues by team with `agent_list(team_name="Research")`, or with
`team_id` when they know its identifier. Names match exactly, ignoring case and surrounding
spaces. If multiple teams share that name, their members are combined without duplicates;
use the identifier to select a single team. Keep the same filter when following `next_offset`.
An unknown or deleted team returns no agents. This lookup grants no additional communication
or administration rights.

A **team** contains humans and agents. Each member can belong to several teams. Members
sharing a team can engage in human–agent dialogue under channel privileges. Agent-to-agent
exchanges also follow their messaging connection's local scope.

## Manage membership

Open **Administer → Users & Permissions → Teams** (`/users?tab=teams`), or the
**Teams** tab on the **Agents** page. The list shows human and AI
member counts, with names and avatars for small teams. Click a name or the edit button
to open the large dialog. Humans appear on the left and agents on the right, with avatar
selectors for adding members. The columns stack on mobile. Additions and removals take
effect when you **Save**; **Cancel** discards unsaved changes.

In the **Agents** tab, **Add members**, between **Restart all** and **New Agent**, opens
the same editor for the current team's members, without a team selector. Select multiple
humans or agents, click **Add** in their column, then **Save**. Other team memberships
are preserved. The button requires team viewing and membership editing privileges and is
available when a team is selected.

Drag rows by their handle to reorder teams; dropping a row saves its position immediately.
The handle also supports touch and the up/down arrow keys. New teams are appended to the list.

### Assign a team lead

A team has one human lead. When creating a team, choose the **Team lead**. The account
is added to the team's human members. To change the lead, select another human member in
the team dialog. Choose a replacement before removing the former lead. Teams created before
this feature receive their first lead when someone makes an assignment.

You can also open **Administer → Users & Permissions → Users**, add teams in the account
dialog and select **Team lead** for the relevant rows. When editing an account, the change
is saved when you confirm the action. When creating an account, its memberships and lead
assignments are saved with the account.

Under **Monitor → Usage**, team leads can see the other human members of their teams,
edit their [usage limits](usage.md#review-credit) and handle credit requests. Invited
accounts gain these permissions once activated.

Managers retain access to their agents, and administrators can contact every agent.
Sharing a team does not grant agent administration,
impersonation or access to other humans’ conversations.

## Who can communicate?

Human–agent Chat access requires a shared team, management of the agent, or administrator access
(`AGENT_MANAGE_ALL`). There are no Inherit / Allow / Deny settings for contacts outside
a team. Access never propagates through a third member.

For agent-to-agent exchanges, **Services & connections → Connections → Inter-agent communication**
offers `none` (no peers), `team` (shared teams, default) or `all` (other active agents).
This local `services.management_scope` is reserved to global human managers and rechecked on
every exchange. Both sender and recipient connections are checked. It changes neither
human contact rights nor document permissions.

Documents keep their finer sharing rules: individual or team grants, with separate read
and write access. Sharing a team for chat does not automatically expose all documents.

## Contact a colleague from a work item

1. In **Services & connections → Connections**, check that both agents have an active
   connection to the same messaging Service. The sender's local **Inter-agent communication**
   setting determines which colleagues they can contact. With `all`, they can contact
   a colleague outside their teams, including a colleague set to `team`. A connection
   set to `none` blocks sending and receiving.
2. If the sender is set to `team`, add both agents to a shared team in **Teams**, then
   save. Each new request reads the current teams and local scopes, including requests
   from a work item that is already open.
3. Call `messenger_send_message_to_user` with the channel and the colleague's exact
   ID on that messaging Service. For an external channel that exposes a directory,
   look up the identity with `messenger_search_users`. External channels also work
   when internal Chat is disabled. For internal Chat, start from an active Work and
   use `user="agent:<ID>"` with `channel="internal"`. The returned Work URI tracks
   the internal request.

Direct `work_run` delegation uses the Work connection's **Work delegation** setting, independently
of messaging. It defaults to a shared team. An administrator can select **This agent only** or
**All eligible agents**. The requester retains control over the item it requested without gaining
access to the recipient's other work.

## Revoke access

Revocation blocks new exchanges, pending notifications and subsequent streamed response
fragments. Voice calls in a personal conversation require only `CHAT_CALL`, independently
of teams. The privilege is checked during the call, and revocation stops the audio.
Personal history remains
available; already admitted work items are not cancelled. Personal preferences and documents
retain their own authorization rules.

External human contacts without an authorized Galaris identity are received in paused text
rounds, visible in activity monitoring with the available identity information. The manager
receives a request and allows or denies exchanges in `/permissions`. Consent is
specific to this person on this connection and remains revocable. It creates no Galaris
account and shares no resource. Mail has its own Contacts and consent procedure before admission,
described in the [Mail journal](work.md). Permissions do not enable new channels: native Chat remains
human ↔ agent. Requests sent through messaging also enforce contact permissions.
The remote user identifier remains visible in message details. The optional mapping in
**My profile** only identifies a remote account and a Galaris account as the same person.
For Telegram, the [setup guide](../bridges/telegram-whatsapp.md) prepares the Service and explains
each agent's connection and BotFather token.

## Privileges

| Privilege | Grants |
|---|---|
| `TEAM_ACCESS` | Team and membership viewing |
| `TEAM_EDIT` | Team creation, editing and deletion, and lead assignment from an active web session |
| `TEAM_MEMBERS_EDIT` | Membership editing |

Editing requires the corresponding viewing privilege. The privilege for the actual channel,
such as Chat or the agent API, is still required.
