select id from payments where status > :s or (status = :s and id > :id) order by status, id
