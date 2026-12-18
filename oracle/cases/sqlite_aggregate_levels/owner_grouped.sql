select u.name, (select json_object('n', max(u.id)) from posts p) as doc from users u group by u.name
