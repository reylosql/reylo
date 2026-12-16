select c.id, (select sum(1)) as one, (select json_agg(1)) as j from customers c
