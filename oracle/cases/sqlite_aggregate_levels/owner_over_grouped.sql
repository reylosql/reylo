select (select json_object('n', max(u.id)) from posts p group by p.user_id) as doc from users u where 0
