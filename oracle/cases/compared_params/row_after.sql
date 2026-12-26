select id from payments where (status, id) > (:s, :id) order by status, id
