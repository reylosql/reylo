select (select json_agg(s.x) from (select max(c.id) as x from drafts) s) as j from customers c
