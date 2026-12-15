select sum(amount) as s, array_agg(amount) as a, json_agg(amount) as j from orders having count(*) > 0
