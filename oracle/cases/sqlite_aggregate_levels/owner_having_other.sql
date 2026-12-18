select (select json_object('t', min(p.title)) from posts p having count(u.title) > 0) as doc from users u
