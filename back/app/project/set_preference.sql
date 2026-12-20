INSERT INTO user_project_preferences(user_id,current_project_id)
SELECT $1,id FROM chosen
ON CONFLICT(user_id) DO UPDATE SET current_project_id=excluded.current_project_id
WHERE user_project_preferences.current_project_id IS DISTINCT FROM excluded.current_project_id
RETURNING current_project_id
