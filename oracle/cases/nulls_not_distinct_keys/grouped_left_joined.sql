select c.id from pp p left join codes c on c.owner = p.id where c.code is null group by c.id
