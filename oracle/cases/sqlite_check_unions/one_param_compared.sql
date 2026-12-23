update orders set status = :status where id = :id and status <> :status returning status
