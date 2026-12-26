select (select top 1 dbo.orgs.id from dbo.plans orgs) as last from dbo.orgs where dbo.orgs.id = :id
