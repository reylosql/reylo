select h.id from hits h join (select sql_big_result distinct padded from hits) g on g.padded = h.padded where h.id = :id
