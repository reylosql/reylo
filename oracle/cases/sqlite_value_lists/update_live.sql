update orgs set live = 0 where live = 1 returning live, coalesce(tier, 'none') as tier
