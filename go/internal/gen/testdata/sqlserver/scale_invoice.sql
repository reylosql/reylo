update invoices set total *= :rate output inserted.total where id = :id
