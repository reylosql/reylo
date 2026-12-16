select u.id, p.` v`, p.v from users u left join (select d.` v`, 1 + 1 as v from (select id from users) d (` v`)) p on p.` v` = u.id + 100 where p.v is not null
