select a.owner_id, o.id from account a join ord o on a.id = o.acct where o.id = :id
