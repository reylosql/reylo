select (select (select json_object('n', min(u.id)) from posts p group by p.user_id) from comments c) as doc from users u where 0
