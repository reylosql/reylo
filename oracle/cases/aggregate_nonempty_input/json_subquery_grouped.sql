select json_build_object('sums', (select json_agg(t) from (select tier, json_agg(id) as ids from customers group by tier) t)) as j
