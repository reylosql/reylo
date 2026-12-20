select (select x from (select json_object('n', max(u.id)) as x from posts p group by p.user_id)) as doc from users u where 0
