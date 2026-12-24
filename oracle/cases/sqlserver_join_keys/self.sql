select a.id, p.owner_id from account a join account p on p.id = a.parent where a.id = :id
