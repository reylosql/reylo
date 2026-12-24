select t.id, m.id as member from teams t left join members m on m.tenant = t.id and m.email = 'x' and m.deleted_at is null where t.id = coalesce(m.tenant, 1)
