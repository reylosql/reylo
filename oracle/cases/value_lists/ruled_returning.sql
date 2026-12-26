insert into ruled values (:id, 'on') returning status, coalesce(status, 'none') as s
