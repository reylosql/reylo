update orders set total *= :rate output inserted.id, inserted.total where id = :id
