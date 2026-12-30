select u.id, (select json_arrayagg(q.j) from (select json_object('title', any_value(p.title)) as j, count(*) as n from posts p where p.user_id = u.id) q) as samples from users u
