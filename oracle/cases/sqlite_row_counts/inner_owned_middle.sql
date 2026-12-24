select (select (select count(p.id) from users x) from posts p) as n from users u
