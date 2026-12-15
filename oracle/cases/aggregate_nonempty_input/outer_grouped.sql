select tier, (select sum(c.id)) as s, (select json_agg(c.id)) as j from customers c group by tier
