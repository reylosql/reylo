select name from kinds left join tokens using (kind, org_id) where kind = 'service'
