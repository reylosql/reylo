select c.phone from orgs o left join shifts2 c on c.id = o.id + 100 where c.note not in ()
