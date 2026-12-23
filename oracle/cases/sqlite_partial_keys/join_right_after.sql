select m.id from members m join teams t on t.id = m.tenant and m.deleted_at is null right join teams u on u.id = t.id and m.email = 'y' where m.tenant = 1 and m.email = 'y' group by m.id
