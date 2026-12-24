select t.id, m.id as member from teams t left join members m on m.tenant = t.id and m.id = 10 where t.id = case when m.tenant is null then 1 else m.tenant end
