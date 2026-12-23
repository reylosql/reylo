declare @at datetime2 = (select min(s) from dbo.coded_history)
select i.sku, c.id from items i join coded for system_time as of @at c on c.code = i.sku where i.acct = 1 and i.sku = 7
