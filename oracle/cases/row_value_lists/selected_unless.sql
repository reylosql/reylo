insert into orders (status) select :status from log where not exists (select 1 from archive where id = :id)
