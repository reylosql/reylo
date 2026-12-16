select c.tier, json_build_object('s', (select sum(c.id)), 'm', (select max(c.id) + 1)) as j from customers c group by c.tier
