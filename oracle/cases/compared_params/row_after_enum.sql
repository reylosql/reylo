select id from tickets where (status, id) > (:s, :id) order by status, id
