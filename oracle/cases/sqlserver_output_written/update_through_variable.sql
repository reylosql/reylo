declare @old nvarchar(20); update orgs set @old = note = null output inserted.note where note is not null
