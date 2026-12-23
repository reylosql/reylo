select m.id from teams t right join members m on m.tenant = t.tenant where m.tenant = 1 and m.email = 'x' and m.deleted_at is null
