delete from paid where id = :id and status = 'paid' returning status, at
