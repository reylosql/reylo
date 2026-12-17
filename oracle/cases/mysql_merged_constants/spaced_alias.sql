select u.id, p.v from users u left join (select id as i, 1 + 1 as ` v` from users) p on p.i = u.id + 100 where p.v is not null
