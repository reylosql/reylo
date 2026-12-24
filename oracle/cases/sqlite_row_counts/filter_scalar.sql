select u.id, (select count(*) filter (where p.user_id = 1) from posts p) as n from users u
