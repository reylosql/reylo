select upper(dbo.orgs.note) as loud, upper(orgs.note) as same from dbo.orgs where dbo.orgs.note is not null
