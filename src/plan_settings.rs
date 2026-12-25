// Performance settings only. Inherit user preferences from the source plan.
pub const VALUES: &[(&str, &str, u32, u32)] = &[
    ("fea3413e-7e05-4911-9a71-700331f1c294", "245d8541-3943-4422-b025-13a784f679b7", 1, 2), // Power plan type
    ("fea3413e-7e05-4911-9a71-700331f1c294", "4faab71a-92e5-4726-b531-224559672d19", 0, 1), // Device idle policy
    ("0012ee47-9041-4b5d-9b77-535fba8b1442", "0b2d69d7-a2a1-449c-9680-f91c70521c60", 0, 1), // AHCI Link Power Management - HIPM/DIPM
    ("0012ee47-9041-4b5d-9b77-535fba8b1442", "51dea550-bb38-4bc4-991b-eacf37be5ec8", 100, 100), // Maximum Power Level
    ("0012ee47-9041-4b5d-9b77-535fba8b1442", "80e3c60e-bb94-4ad8-bbe0-0d3195efc663", 0, 30), // Hard disk burst ignore time
    ("0012ee47-9041-4b5d-9b77-535fba8b1442", "d3d55efd-c1ff-424e-9dc3-441be7833010", 0, 1000), // Secondary NVMe Idle Timeout
    ("0012ee47-9041-4b5d-9b77-535fba8b1442", "d639518a-e56d-4345-8af2-b9f32fb26109", 0, 100), // Primary NVMe Idle Timeout
    ("0012ee47-9041-4b5d-9b77-535fba8b1442", "dab60367-53fe-4fbc-825e-521d069d2456", 0, 100), // AHCI Link Power Management - Adaptive
    ("0012ee47-9041-4b5d-9b77-535fba8b1442", "dbc9e238-6de9-49e3-92cd-8c2b4946b472", 0, 100), // Secondary NVMe Power State Transition Latency Tolerance
    ("0012ee47-9041-4b5d-9b77-535fba8b1442", "fc7372b6-ab2d-43ee-8797-15e9841f2cca", 0, 0), // NVMe NOPPME
    ("0012ee47-9041-4b5d-9b77-535fba8b1442", "fc95af4d-40e7-4b6d-835a-56d131dbc80e", 0, 50), // Primary NVMe Power State Transition Latency Tolerance
    ("02f815b5-a5cf-4c84-bf20-649d1f75d3d8", "4c793e7d-a264-42e1-87d3-7a0d2f523ccd", 1, 0), // JavaScript Timer Frequency
    ("19cbb8fa-5279-450e-9fac-8a3d5fedd0c1", "12bbebe6-58d6-4636-95bb-3217ef867c1a", 0, 2), // Power Saving Mode
    ("2a737441-1930-4402-8d77-b2bebba308a3", "0853a681-27c8-4100-a2fd-82013e970683", 0, 50), // Hub Selective Suspend Timeout
    ("2a737441-1930-4402-8d77-b2bebba308a3", "48e6b7a6-50f5-4782-a5d4-53bb8f07e226", 0, 1), // USB selective suspend setting
    ("2a737441-1930-4402-8d77-b2bebba308a3", "498c044a-201b-4631-a522-5c744ed4e678", 1, 0), // Setting IOC on all TDs
    ("2a737441-1930-4402-8d77-b2bebba308a3", "d4e98f31-5ffe-4ce1-be31-1b38b384c009", 0, 2), // USB 3 Link Power Mangement
    ("2e601130-5351-4d9d-8e04-252966bad054", "3166bc41-7e98-4e03-b34e-ec0f5f2b218e", 4294967295, 300), // Execution Required power request time-out
    ("2e601130-5351-4d9d-8e04-252966bad054", "c36f0eb4-2988-4a70-8eee-0884fc2c2433", 0, 60000), // IO coalescing time-out
    ("2e601130-5351-4d9d-8e04-252966bad054", "c42b79aa-aa3a-484b-a98f-2cf32aa90a28", 0, 0), // Processor Idle Resiliency Timer Resolution
    ("2e601130-5351-4d9d-8e04-252966bad054", "d502f7ee-1dc7-4efd-a55d-f04b6f5c0545", 1, 1), // Deep Sleep Enabled/Disabled
    ("48672f38-7a9a-4bb2-8bf8-3d85be19de4e", "2bfc24f9-5ea2-4801-8213-3dbae01aa39d", 0, 0), // Interrupt Steering Mode
    ("48672f38-7a9a-4bb2-8bf8-3d85be19de4e", "73cde64d-d720-4bb2-a860-c755afe77ef2", 50, 50), // Target Load
    ("48672f38-7a9a-4bb2-8bf8-3d85be19de4e", "d6ba4903-386f-4c2c-8adb-5c21b3328d25", 100, 100), // Unparked time trigger
    ("501a4d13-42af-4429-9fd1-a8218c268e20", "ee12f906-d277-404b-b6da-e5fa1a576df5", 0, 2), // Link State Power Management
    ("54533251-82be-4824-96c1-47b60b740d00", "06cadf0e-64ed-448a-8927-ce7bf90eb35d", 30, 90), // Processor performance increase threshold
    ("54533251-82be-4824-96c1-47b60b740d00", "06cadf0e-64ed-448a-8927-ce7bf90eb35e", 60, 90), // Processor performance increase threshold for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "0cc5b647-c1df-4637-891a-dec35c318583", 100, 10), // Processor performance core parking min cores
    ("54533251-82be-4824-96c1-47b60b740d00", "0cc5b647-c1df-4637-891a-dec35c318584", 0, 0), // Processor performance core parking min. cores for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "12a0ab44-fe28-4fa9-b3bd-4b64f44960a6", 10, 30), // Processor performance decrease threshold
    ("54533251-82be-4824-96c1-47b60b740d00", "12a0ab44-fe28-4fa9-b3bd-4b64f44960a7", 20, 30), // Processor performance decrease threshold for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "12fd031f-53d2-4bf4-ac6d-c699fc9538c7", 0, 0), // Hybrid containment zone important utility percentage
    ("54533251-82be-4824-96c1-47b60b740d00", "1a98ad09-af22-42ca-8e61-f0a5802c270a", 0, 0), // Processor Restriction Count
    ("54533251-82be-4824-96c1-47b60b740d00", "1facfc65-a930-4bc5-9f38-504ec097bbc0", 50, 50), // Initial performance for Processor Power Efficiency Class 1 when unparked
    ("54533251-82be-4824-96c1-47b60b740d00", "2430ab6f-a520-44a2-9601-f7f23b5134b1", 97, 97), // Processor performance core parking concurrency threshold
    ("54533251-82be-4824-96c1-47b60b740d00", "2ddd5a84-5a71-437e-912a-db0b8c788732", 7, 3), // Processor performance core parking increase time
    ("54533251-82be-4824-96c1-47b60b740d00", "36687f9e-e3a5-4dbf-b1dc-15eb381c6863", 0, 50), // Processor energy performance preference policy
    ("54533251-82be-4824-96c1-47b60b740d00", "36687f9e-e3a5-4dbf-b1dc-15eb381c6864", 0, 50), // Processor energy performance preference policy for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "36687f9e-e3a5-4dbf-b1dc-15eb381c6865", 0, 50), // Processor energy performance preference policy for Processor Power Efficiency Class 2
    ("54533251-82be-4824-96c1-47b60b740d00", "3b04d4fd-1cc7-4f23-ab1c-d1337819c4bb", 2, 2), // Allow Throttle States
    ("54533251-82be-4824-96c1-47b60b740d00", "4009efa7-e72d-4cba-9edf-91084ea8cbc3", 1, 1), // Processor performance increase time for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "40fbefc7-2e9d-4d25-a185-0cfd8574bac6", 1, 0), // Processor performance decrease policy
    ("54533251-82be-4824-96c1-47b60b740d00", "40fbefc7-2e9d-4d25-a185-0cfd8574bac7", 0, 0), // Processor performance decrease policy for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "43f278bc-0f8a-46d0-8b31-9a23e615d713", 0, 0), // Long running threads' processor architecture lower limit
    ("54533251-82be-4824-96c1-47b60b740d00", "447235c7-6a8d-4cc0-8e24-9eaf70b96e2b", 0, 0), // Processor performance core parking parked performance state
    ("54533251-82be-4824-96c1-47b60b740d00", "447235c7-6a8d-4cc0-8e24-9eaf70b96e2c", 0, 0), // Processor performance core parking parked performance state for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "45bcc044-d885-43e2-8605-ee0ec6e96b59", 100, 40), // Processor performance boost policy
    ("54533251-82be-4824-96c1-47b60b740d00", "465e1f50-b610-473a-ab58-00d1077dc418", 2, 0), // Processor performance increase policy
    ("54533251-82be-4824-96c1-47b60b740d00", "465e1f50-b610-473a-ab58-00d1077dc419", 3, 3), // Processor performance increase policy for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "4b70f900-cdd9-4e66-aa26-ae8417f98173", 100, 100), // Latency sensitivity hint processor energy performance preference
    ("54533251-82be-4824-96c1-47b60b740d00", "4b70f900-cdd9-4e66-aa26-ae8417f98174", 100, 100), // Latency sensitivity hint processor energy performance preference for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "4b70f900-cdd9-4e66-aa26-ae8417f98175", 100, 100), // Latency sensitivity hint processor energy performance preference for Processor Power Efficiency Class 2
    ("54533251-82be-4824-96c1-47b60b740d00", "4b92d758-5a24-4851-a470-815d78aee119", 40, 20), // Processor idle demote threshold
    ("54533251-82be-4824-96c1-47b60b740d00", "4bdaf4e9-d103-46d7-a5f0-6280121616ef", 90, 90), // Processor performance core parking distribution threshold
    ("54533251-82be-4824-96c1-47b60b740d00", "4d2b0152-7d5c-498b-88e2-34345392a2c5", 10, 30), // Processor performance time check interval
    ("54533251-82be-4824-96c1-47b60b740d00", "4e4450b3-6179-4e91-b8f1-5bb9938f81a1", 0, 0), // Processor duty cycling
    ("54533251-82be-4824-96c1-47b60b740d00", "53824d46-87bd-4739-aa1b-aa793fac36d6", 0, 0), // Short running threads' processor architecture lower limit
    ("54533251-82be-4824-96c1-47b60b740d00", "5ba7419a-295c-4b02-841b-66799388d6da", 0, 0), // WPS minimum efficiency score for small cores
    ("54533251-82be-4824-96c1-47b60b740d00", "5d76a2ca-e8c0-402f-a133-2158492d58ad", 0, 0), // Processor idle disable
    ("54533251-82be-4824-96c1-47b60b740d00", "603fe9ce-8d01-4b48-a968-1d706c28fd5c", 100, 100), // Processor resource priority
    ("54533251-82be-4824-96c1-47b60b740d00", "603fe9ce-8d01-4b48-a968-1d706c28fd5d", 100, 100), // Processor resource priority for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "603fe9ce-8d01-4b48-a968-1d706c28fd5e", 100, 100), // Processor resource priority for Processor Power Efficiency Class 2
    ("54533251-82be-4824-96c1-47b60b740d00", "60fbe21b-efd9-49f2-b066-8674d8e9f423", 1, 1), // Hetero containment policy.
    ("54533251-82be-4824-96c1-47b60b740d00", "616cdaa5-695e-4545-97ad-97dc2d1bdd88", 50, 50), // Latency sensitivity hint min. unparked cores/packages
    ("54533251-82be-4824-96c1-47b60b740d00", "616cdaa5-695e-4545-97ad-97dc2d1bdd89", 0, 0), // Latency sensitivity hint min. unparked cores/packages for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "619b7505-003b-4e82-b7a6-4dd29c300971", 99, 99), // Latency sensitivity hint processor performance
    ("54533251-82be-4824-96c1-47b60b740d00", "619b7505-003b-4e82-b7a6-4dd29c300972", 50, 50), // Latency sensitivity hint processor performance for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "619b7505-003b-4e82-b7a6-4dd29c300973", 50, 50), // Latency sensitivity hint processor performance for Processor Power Efficiency Class 2
    ("54533251-82be-4824-96c1-47b60b740d00", "64fcee6b-5b1f-45a4-a76a-19b2c36ee290", 1, 1), // Processor performance increase time for a containment zone
    ("54533251-82be-4824-96c1-47b60b740d00", "6788488b-1b90-4d11-8fa7-973e470dff47", 0, 0), // Processor hybrid containment concurrency threshold
    ("54533251-82be-4824-96c1-47b60b740d00", "69439b22-221b-4830-bd34-f7bcece24583", 0, 0), // Processor efficiency containment concurrency threshold
    ("54533251-82be-4824-96c1-47b60b740d00", "6c2993b0-8f48-481f-bcc6-00dd2742aa06", 0, 0), // Processor idle threshold scaling
    ("54533251-82be-4824-96c1-47b60b740d00", "6ece9e1f-b6dd-42bf-b1b7-5a512b10c092", 0, 0), // Efficiency containment zone important utility percentage
    ("54533251-82be-4824-96c1-47b60b740d00", "6ff13aeb-7897-4356-9999-dd9930af065f", 1, 1), // Processor performance decrease time for a containment zone.
    ("54533251-82be-4824-96c1-47b60b740d00", "71021b41-c749-4d21-be74-a00f335d582b", 0, 0), // Processor performance core parking decrease policy
    ("54533251-82be-4824-96c1-47b60b740d00", "75b0ae3f-bce0-45a7-8c89-c9611c25e100", 0, 0), // Maximum processor frequency
    ("54533251-82be-4824-96c1-47b60b740d00", "75b0ae3f-bce0-45a7-8c89-c9611c25e101", 0, 0), // Maximum processor frequency for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "75b0ae3f-bce0-45a7-8c89-c9611c25e102", 0, 0), // Maximum processor frequency for Processor Power Efficiency Class 2
    ("54533251-82be-4824-96c1-47b60b740d00", "7b224883-b3cc-4d79-819f-8374152cbe7c", 60, 40), // Processor idle promote threshold
    ("54533251-82be-4824-96c1-47b60b740d00", "7d24baa7-0b84-480f-840c-1b0743c00f5f", 1, 1), // Processor performance history count
    ("54533251-82be-4824-96c1-47b60b740d00", "7d24baa7-0b84-480f-840c-1b0743c00f60", 1, 1), // Processor performance history count for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "7f2492b6-60b1-45e5-ae55-773f8cd5caec", 3, 3), // Processor performance decrease time for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "7f2f5cfa-f10c-4823-b5e1-e93ae85f46b5", 4, 4), // Heterogeneous policy in effect
    ("54533251-82be-4824-96c1-47b60b740d00", "828423eb-8662-4344-90f7-52bf15870f5a", 255, 255), // Short running threads' processor architecture upper limit
    ("54533251-82be-4824-96c1-47b60b740d00", "893dee8e-2bef-41e0-89c6-b55d0929964c", 5, 5), // Minimum processor state
    ("54533251-82be-4824-96c1-47b60b740d00", "893dee8e-2bef-41e0-89c6-b55d0929964d", 100, 5), // Minimum processor state for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "893dee8e-2bef-41e0-89c6-b55d0929964e", 100, 5), // Minimum processor state for Processor Power Efficiency Class 2
    ("54533251-82be-4824-96c1-47b60b740d00", "8baa4a8a-14c6-4451-8e8b-14bdbd197537", 1, 1), // Processor performance autonomous mode
    ("54533251-82be-4824-96c1-47b60b740d00", "93b8b6dc-0698-4d1c-9ee4-0644e900c85d", 5, 5), // Heterogeneous thread scheduling policy
    ("54533251-82be-4824-96c1-47b60b740d00", "943c8cb6-6f93-4227-ad87-e9a3feec08d1", 60, 85), // Processor performance core parking over-utilisation threshold
    ("54533251-82be-4824-96c1-47b60b740d00", "94d3a615-a899-4ac5-ae2b-e4d8f634367f", 1, 0), // System cooling policy
    ("54533251-82be-4824-96c1-47b60b740d00", "97cfac41-2217-47eb-992d-618b1977c907", 0, 0), // Processor performance core parking soft park latency
    ("54533251-82be-4824-96c1-47b60b740d00", "984cf492-3bed-4488-a8f9-4286c97bf5aa", 1, 1), // Processor performance increase time
    ("54533251-82be-4824-96c1-47b60b740d00", "984cf492-3bed-4488-a8f9-4286c97bf5ab", 1, 1), // Processor performance increase time for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "9943e905-9a30-4ec1-9b99-44dd3b76f7a2", 0, 0), // Processor idle state maximum
    ("54533251-82be-4824-96c1-47b60b740d00", "b000397d-9b0b-483d-98c9-692a6060cfbf", 255, 255), // Processor performance level increase threshold for Processor Power Efficiency Class 1 processor count increase
    ("54533251-82be-4824-96c1-47b60b740d00", "b000397d-9b0b-483d-98c9-692a6060cfc0", 255, 255), // Processor performance level increase threshold for Processor Power Efficiency Class 2 processor count increase
    ("54533251-82be-4824-96c1-47b60b740d00", "b0deaf6b-59c0-4523-8a45-ca7f40244114", 0, 0), // Module unpark policy
    ("54533251-82be-4824-96c1-47b60b740d00", "b28a6829-c5f7-444e-8f61-10e24e85c532", 0, 0), // Smt threads unpark policy
    ("54533251-82be-4824-96c1-47b60b740d00", "b669a5e9-7b1d-4132-baaa-49190abcfeb6", 0, 0), // Complex unpark policy
    ("54533251-82be-4824-96c1-47b60b740d00", "bae08b81-2d5e-4688-ad6a-13243356654b", 2, 5), // Heterogeneous short running thread scheduling policy
    ("54533251-82be-4824-96c1-47b60b740d00", "bc5038f7-23e0-4960-96da-33abaf5935ec", 100, 100), // Maximum processor state
    ("54533251-82be-4824-96c1-47b60b740d00", "bc5038f7-23e0-4960-96da-33abaf5935ed", 100, 100), // Maximum processor state for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "bc5038f7-23e0-4960-96da-33abaf5935ee", 100, 100), // Maximum processor state for Processor Power Efficiency Class 2
    ("54533251-82be-4824-96c1-47b60b740d00", "be337238-0d82-4146-a960-4f3749d470c7", 2, 2), // Processor performance boost mode
    ("54533251-82be-4824-96c1-47b60b740d00", "bf903d33-9d24-49d3-a468-e65e0325046a", 255, 255), // Long running threads' processor architecture upper limit
    ("54533251-82be-4824-96c1-47b60b740d00", "c4581c31-89ab-4597-8e2b-9c9cab440e6b", 50000, 50000), // Processor idle time check
    ("54533251-82be-4824-96c1-47b60b740d00", "c7be0679-2817-4d69-9d02-519a537ed0c6", 0, 0), // Processor performance core parking increase policy
    ("54533251-82be-4824-96c1-47b60b740d00", "cfeda3d0-7697-4566-a922-a9086cd49dfa", 30000, 30000), // Processor autonomous activity window
    ("54533251-82be-4824-96c1-47b60b740d00", "d8edeb9b-95cf-4f95-a73c-b061973693c8", 1, 1), // Processor performance decrease time
    ("54533251-82be-4824-96c1-47b60b740d00", "d8edeb9b-95cf-4f95-a73c-b061973693c9", 2, 2), // Processor performance decrease time for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "d92998c2-6a48-49ca-85d4-8cceec294570", 0, 0), // Short vs. long running thread threshold
    ("54533251-82be-4824-96c1-47b60b740d00", "dfd10d17-d5eb-45dd-877a-9a34ddd15c82", 20, 10), // Processor performance core parking decrease time
    ("54533251-82be-4824-96c1-47b60b740d00", "e0007330-f589-42ed-a401-5ddb10e785d3", 0, 0), // Processor performance core parking utility distribution
    ("54533251-82be-4824-96c1-47b60b740d00", "ea062031-0e34-4ff1-9b6d-eb1059334028", 100, 100), // Processor performance core parking max cores
    ("54533251-82be-4824-96c1-47b60b740d00", "ea062031-0e34-4ff1-9b6d-eb1059334029", 100, 100), // Processor performance core parking max. cores for Processor Power Efficiency Class 1
    ("54533251-82be-4824-96c1-47b60b740d00", "f735a673-2066-4f80-a0c5-ddee0cf1bf5d", 20, 20), // Processor performance core parking concurrency headroom threshold
    ("54533251-82be-4824-96c1-47b60b740d00", "f8861c27-95e7-475c-865b-13c0cb3f9d6b", 255, 255), // Processor performance level decrease threshold for Processor Power Efficiency Class 1 processor count decrease
    ("54533251-82be-4824-96c1-47b60b740d00", "f8861c27-95e7-475c-865b-13c0cb3f9d6c", 255, 255), // Processor performance level decrease threshold for Processor Power Efficiency Class 2 processor count decrease
    ("54533251-82be-4824-96c1-47b60b740d00", "fddc842b-8364-4edc-94cf-c17f60de1c80", 100, 100), // A floor performance for Processor Power Efficiency Class 0 when there are Processor Power Efficiency Class 1 processors unparked
    ("5fb4938d-1ee8-4b0f-9a3c-5036b0ab995c", "dd848b2a-8a5d-4451-9ae2-39cd41658f6c", 0, 0), // GPU preference policy
];
