select c.given from unnest(:contacts::contacts[]) as c
