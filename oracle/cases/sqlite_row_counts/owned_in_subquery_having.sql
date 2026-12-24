select (select p.user_id from posts p group by p.user_id having count(u.id) > 0) as n from users u
