insert into orders (id, details) values (:id, :details) on duplicate key update details = :details
