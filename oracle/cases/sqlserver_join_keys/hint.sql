select o.id, a.owner_id from ord o join account a with (nolock) on a.id = o.acct where o.id = :id
