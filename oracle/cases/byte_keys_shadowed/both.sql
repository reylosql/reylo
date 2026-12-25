select role from grants where org = decode(:org, 'hex') and person = :person::uuid
