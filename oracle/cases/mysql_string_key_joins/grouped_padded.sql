select h.id, g.ns from hits h join (select padded, json_arrayagg(n) as ns from hits group by padded) g on g.padded = h.padded where h.id = :id
