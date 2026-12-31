update orders set details = json_set(details, '$.n', cast(:n as json)) where id = :id
