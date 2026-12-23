select m.id from teams t right join members m on m.tenant = t.tenant and m.deleted_at is null where m.tenant = 1 and m.email = 'x' group by m.id
