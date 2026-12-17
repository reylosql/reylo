select json_arrayagg(u.id) over () as ids, (select json_arrayagg(p.id) over () from posts p limit 1) as other from users u
