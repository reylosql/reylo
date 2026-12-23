declare @at datetime2 = (select min(s) from dbo.coded_history)
select id, code from coded for system_time as of @at where id = 1
