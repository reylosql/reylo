select m.id from teams t join members m on m.tenant = 1 and m.email = 'x' and m.deleted_at is null right join teams u on u.id = t.id and u.id = 1 group by m.id
