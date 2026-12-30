select u.id, json_object('posts', count(*), 'role', coalesce(b.badge, json_object())) as doc from users u join posts p on p.user_id = u.id, badges b where b.id = u.id group by u.id
