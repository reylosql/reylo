select id, json_object('user', ifnull(user_id, null), 'at', coalesce(created_at, null), 'note', coalesce(note, null)) as doc from posts
