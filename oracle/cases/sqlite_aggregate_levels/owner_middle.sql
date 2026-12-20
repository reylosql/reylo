select (select (select json_object('n', min(c.id)) from posts p group by p.user_id) from comments c where 0) as doc from users u
