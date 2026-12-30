select to_jsonb(input.contact) as doc, input.homes from :input::row(contact contacts, homes address[]) as input
