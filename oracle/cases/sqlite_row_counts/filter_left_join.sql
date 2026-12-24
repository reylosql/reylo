select u.id, c.n from users u left join (select count(*) filter (where p.id > 0) as n from posts p) c on true
