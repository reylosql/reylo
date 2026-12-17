select (select count(*) filter (where u.id > 0) from posts p) as n from users u
