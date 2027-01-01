insert into orders (status) select :status from log where :status <> 'gone'
