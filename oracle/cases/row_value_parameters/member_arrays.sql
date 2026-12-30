select cardinality(input.lists) as lists from :input::row(lists addresses[]) as input
