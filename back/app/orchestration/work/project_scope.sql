AND (a.user_id=$2 OR $3 OR w.agent_id=$4 OR w.requester_agent_id=$4
  OR $5='all' OR ($5='team' AND EXISTS(
      SELECT FROM public.agent_team_peers m
      WHERE m.agent_id=$4 AND m.peer_id=w.agent_id)))
