select c.id from teams t left join settings c on c.tenant = t.id where c.id = 1 group by c.id
