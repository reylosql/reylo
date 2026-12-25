update orgs set [qty ] = null output inserted.qty where qty is not null and id = :id
