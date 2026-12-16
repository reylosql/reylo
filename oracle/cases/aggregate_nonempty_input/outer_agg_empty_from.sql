select c.tier, (select sum(c.id) from drafts) as s, json_build_object('j', (select json_agg(c.id) from drafts)) as j from customers c group by c.tier
