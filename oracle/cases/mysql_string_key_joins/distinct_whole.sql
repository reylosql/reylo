select h.id from hits h join (select sql_big_result distinct whole from hits) g on g.whole = h.whole where h.id = :id
