declare @at datetime2 = (select min(s) from dbo.coded_history)
select o.id, c.code from ord o join coded for system_time as of @at c on c.id = o.acct where o.id = :id
