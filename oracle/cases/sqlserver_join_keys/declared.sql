declare @o int = 1
select o.id, a.owner_id from ord o join account a on a.id = o.acct where o.id = @o
