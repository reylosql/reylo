select c.id from teams t left join codes c on c.tenant = t.id where c.code is null group by c.id
