with account as (select id, owner_id from dbo.account union all select id, owner_id from dbo.account) select o.id, a.owner_id from ord o join account a on a.id = o.acct where o.id = :id
