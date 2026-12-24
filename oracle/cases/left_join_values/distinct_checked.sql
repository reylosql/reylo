select distinct c.tag from teams t left join settings c on c.tenant = t.id
