select m.id from teams t join members m on m.tenant = 1 and m.email = 'x' and m.deleted_at is null right join levels u on u.id = t.id group by m.id
