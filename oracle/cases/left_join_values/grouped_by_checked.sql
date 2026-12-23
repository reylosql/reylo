select c.id from teams t left join settings c on c.tenant = t.id group by c.id
