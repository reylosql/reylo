select t.id, m.id as member from teams t left join members m on m.tenant = t.tenant and m.email = 'x' and m.deleted_at is null where t.id = 1
