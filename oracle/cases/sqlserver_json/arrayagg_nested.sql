select (select json_arrayagg(p.score order by p.id) as scores from posts p where p.user_id = u.id for json path) as doc from users u
