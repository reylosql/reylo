select o.id, a.owner_id from ord o with (nolock) join account a with (nolock) on a.id = o.acct where o.id = :id
