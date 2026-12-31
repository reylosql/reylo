select l.id from lodgers l, :input::row(homes public._known_address) as input where l.homes = input.homes
