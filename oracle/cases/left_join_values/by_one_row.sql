select t.id, m.tenant from teams t left join (select 2 as tenant) m on m.tenant = t.id where t.id = coalesce(m.tenant, 1)
