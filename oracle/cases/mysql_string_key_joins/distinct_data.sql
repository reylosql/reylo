select h.id from hits h join (select sql_big_result distinct data from hits) g on g.data = h.data where h.id = :id
