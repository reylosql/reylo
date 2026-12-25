select d.n, 1 as 'a\\''b' from users x left join (select id, id + 1 as n from users) d on d.id = x.id + 1000
