select (select count(*) filter (where p.id > 0) from posts p) as n from users u
