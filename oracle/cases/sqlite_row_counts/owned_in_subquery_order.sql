select (select max(p.id) from posts p order by count(u.id)) as n from users u
