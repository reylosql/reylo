select sum(id) as s, json_agg(id) as j from customers group by tier
