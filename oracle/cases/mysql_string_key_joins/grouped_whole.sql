select h.id, g.ns from hits h join (select whole, json_arrayagg(n) as ns from hits group by whole) g on g.whole = h.whole where h.id = :id
