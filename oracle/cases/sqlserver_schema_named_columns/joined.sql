select dbo.orgs.name, dbo.plans.label from dbo.orgs join dbo.plans on dbo.plans.id = dbo.orgs.plan_id where dbo.orgs.id = :id
