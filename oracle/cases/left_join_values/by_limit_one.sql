select t.id, m.tenant from teams t left join (select tenant from members order by id limit 1) m on m.tenant = t.id where t.id = coalesce(m.tenant, 1)
