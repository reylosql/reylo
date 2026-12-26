update orgs set status = 'gone' where status = 'live' returning status, live
