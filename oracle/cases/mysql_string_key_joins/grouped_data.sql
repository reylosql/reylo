select h.id, g.ns from hits h join (select data, json_arrayagg(n) as ns from hits group by data) g on g.data = h.data where h.id = :id
