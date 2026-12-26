update dbo.orgs set name = :name output inserted.name where dbo.orgs.id = :id
