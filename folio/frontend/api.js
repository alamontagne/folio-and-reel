/* ==========================================================================
   Folio — API adapter
   Speaks the Folio REST contract (API_CONTRACT.md v1, base /api) when a
   backend answers GET /api/health; otherwise serves SAMPLE DATA from a local
   mock store. Reading state is always mirrored in localStorage so progress
   survives reloads and offline use.
   ========================================================================== */
(function () {
  "use strict";

  var STORE_KEY = "folio.x-to-read.v1";
  var WPM = 238;
  var LONG_MINUTES = 6;
  var SAMPLE_MINUTES = { "sample-01": 9, "sample-02": 4, "sample-03": 12, "sample-04": 8, "sample-05": 3, "sample-06": 7, "sample-07": 4, "sample-08": 11, "sample-09": 10, "sample-10": 3 };

  /* ------------------------------------------------------------ Sample data */
  // All sample authors and posts are invented for the prototype.
  function P(t) { return { type: "paragraph", text: t }; }
  function H(t) { return { type: "heading", text: t }; }
  function Q(t) { return { type: "quote", text: t }; }
  function L(t) { return { type: "list_item", text: t }; }

  var SAMPLE = [
    {
      id: "sample-01", syncBatch: 0,
      title: "The quiet case for boring infrastructure",
      author_name: "Mara Ellison", author_handle: "maraellison",
      published_at: "2026-12-21T13:10:00Z", content_type: "x_article",
      summary: "Reliability rarely comes from cleverness. The systems that stay up are the ones whose failure modes are understood, rehearsed, and deliberately dull.",
      takeaways: ["Prefer components your team can explain at 3 a.m.", "Rehearse failure before it rehearses you."],
      blocks: [
        P("Every few years a new piece of infrastructure arrives promising to remove the operational burden of the last one. Sometimes it does. More often it moves the burden somewhere less visible, where it waits for a Friday evening."),
        P("The quiet case for boring infrastructure is not nostalgia. It is an argument about where complexity should live. A system is boring when the people who run it can predict how it behaves under stress, explain why it failed, and restore it without inventing a new procedure on the spot."),
        H("Predictability is a feature"),
        P("When a service depends on a database that has been operated for fifteen years, its failure modes are documented in incident reports, mailing lists, and the memories of tired engineers. That documentation is infrastructure too. It is the part that tells you which graph to open first."),
        P("Newer systems can be excellent, but they arrive with fewer stories. Until those stories exist, every incident is partly research. Research is expensive when customers are waiting."),
        Q("Boring does not mean old. It means legible under pressure."),
        H("Where novelty pays"),
        P("None of this argues against change. It argues for changing one load-bearing thing at a time, behind a path you can reverse. The teams that adopt new tools well tend to run them beside the old ones for a while, compare behaviour, and keep the rollback rehearsed."),
        P("A useful test before adopting anything: if this fails at the worst possible hour, who can fix it, and what will they look at first? If the answer is vague, the tool may still be right, but it is not yet boring enough to carry production."),
        H("The compounding effect"),
        P("Boring choices compound quietly. Each one removes a small amount of uncertainty from the next decision. Over a few years the result is a platform that feels uneventful, which is the highest compliment an operator can give."),
        P("The exciting work can happen above that layer: in the product, the models, the experience. Infrastructure earns its keep by being the part nobody has to think about."),
        H("The cost of cleverness"),
        P("Clever infrastructure often optimises for the happy path. It removes steps, hides machinery, and makes the common case feel effortless. The trouble arrives when the happy path ends. Hidden machinery is hard to inspect, and removed steps are sometimes the ones that made recovery possible."),
        P("A duller design leaves the machinery visible. It may take one more command to operate, but that command is also the one that shows you what is happening. Visibility is not elegance, yet it is what lets a tired person act correctly."),
        P("This is why experienced operators sometimes resist automation that cannot be paused. Automation that runs without a clear off switch turns a small mistake into a fast one. A manual step, kept on purpose, can be the brake."),
        H("Choosing what to standardise"),
        P("Boring systems are usually standardised systems. The same way of deploying, the same way of logging, the same place to look for configuration. Standardisation is unglamorous because its benefit is the absence of surprise, and absence is hard to celebrate."),
        P("The useful question is which parts deserve to be identical everywhere. The parts that carry risk when they differ, such as access, backups, and monitoring, are good candidates. The parts that express the product can stay varied."),
        Q("Standardise the things that hurt when they are different."),
        P("Teams sometimes standardise the wrong layer. They enforce a single framework for writing features while letting every service invent its own backup routine. The framework choice rarely causes an outage. The backup routine sometimes does."),
        H("Maintenance as design"),
        P("Infrastructure is designed twice: once when it is built, and again every time it is maintained. A system that is easy to maintain will be maintained. A system that requires heroics will slowly drift from its intended state."),
        P("Designing for maintenance means choosing upgrades that are routine, versions that are supported, and configurations that can be read without a decoder. It means writing the runbook while the reasoning is still fresh."),
        P("It also means accepting that some improvements are not worth their operational weight. A small gain in speed can cost a large gain in fragility. The boring choice is to ask what the gain costs on the worst day, not the best one."),
        H("A calm measure of success"),
        P("The success of boring infrastructure is measured in uneventful weeks. Nothing pages, nothing surprises, and the people who depend on it forget it is there. That forgetting is earned."),
        P("When something does break, the same qualities show their value. The failure is contained, the cause is legible, and the fix is familiar. Calm is not the absence of failure. It is the presence of a known way back.")
      ]
    },
    {
      id: "sample-02", syncBatch: 0,
      title: "Zone 2 is not a pace, it is a conversation you can hold",
      author_name: "Theo Nakamura", author_handle: "theo_endurance",
      published_at: "2026-12-18T11:30:00Z", content_type: "long_post",
      blocks: [
        P("Most people who start doing Zone 2 work spend the first month going too hard. It feels too easy, so they nudge the pace up until it feels like exercise. That nudge is usually the whole mistake."),
        P("The simplest check needs no watch. If you can speak in full sentences without gasping between them, you are probably in the right place. If you can only manage a few words, you have drifted up."),
        P("Heart rate helps, but it lags. On hills, in heat, or after a poor night of sleep, the same pace produces a different effort. Let the effort lead and let the pace be whatever it needs to be."),
        P("The reward is slow and then sudden. After eight or ten weeks, the same easy pace carries a noticeably lower heart rate, and the harder sessions start to feel more repeatable. Nothing about it is dramatic, which is why it works."),
        P("A second check is breathing through the nose. For many people, easy aerobic running stays comfortable with nasal breathing, and the moment the mouth has to open is a hint that the effort has crept up. It is not a rule, but it is a useful nudge."),
        P("On a bike the same idea applies, with one difference: it is easy to push harder without noticing because the bike carries you. Watch the effort on gentle climbs, where pace drops but effort quietly rises. Shift earlier and let the hill slow you down."),
        P("Keep these sessions genuinely easy even when friends pass you or a segment tempts you. The point is the time spent at that effort, not the speed. Over months, the easy pace drifts faster on its own, and that drift is the progress.")
      ]
    },
    {
      id: "sample-03", syncBatch: 0,
      title: "What home networks teach about failure domains",
      author_name: "Priya Raman", author_handle: "priya_nets",
      published_at: "2026-12-15T16:45:00Z", content_type: "x_article",
      summary: "A home network is a small, honest model of larger systems: every shared dependency is a shared failure. Segmenting by purpose, and knowing which device fails open or closed, turns outages into inconveniences.",
      takeaways: ["Draw the dependencies before you need them.", "Decide in advance which services should fail open and which should fail closed."],
      blocks: [
        P("A home network is small enough to hold in your head and complicated enough to surprise you. That combination makes it a good teacher. The lessons it offers about failure domains apply, almost unchanged, to systems many orders of magnitude larger."),
        H("One box, many jobs"),
        P("In many homes a single device routes traffic, hands out addresses, resolves names, and terminates remote access. It is convenient until it is not. When that device reboots for an update, every one of those jobs pauses together, and the household experiences it as the internet being down."),
        P("The fix is not necessarily more hardware. It is knowing which jobs share fate. Once you can list them, you can decide which ones deserve a second copy and which ones can wait ten minutes."),
        H("Name resolution is the quiet dependency"),
        P("DNS is the dependency people notice last and miss most. When resolution fails, connections that would otherwise work appear broken, and the symptoms point everywhere except the cause. Running two resolvers, and knowing which one clients prefer, turns a confusing outage into a short one."),
        Q("If everything stops working at once, look for the thing everything depends on."),
        H("Segmentation by purpose"),
        P("Separating trusted computers, household devices, cameras, and guests is usually described as a security measure. It is also a reliability measure. A misbehaving device on its own segment can flood only its neighbours, and the rules between segments make the intended traffic visible."),
        P("The discipline is in writing down what should be allowed to talk to what. The list is rarely long, and the act of writing it reveals assumptions nobody remembered making."),
        H("Fail open or fail closed"),
        P("Every protective device makes a choice when it fails. A filter that fails open keeps the household online without filtering. One that fails closed protects the network by stopping it. Neither is universally right, but deciding by accident is always wrong."),
        L("Write down each protective component and its failure behaviour."),
        L("Make sure someone else in the house can find that note."),
        L("Test the failure once, on purpose, at a calm moment."),
        H("The calm moment"),
        P("The best time to understand a failure domain is when nothing is failing. Draw the boxes, draw the arrows, and circle anything with more than three arrows pointing at it. Those circles are where the next outage will start, and where a little redundancy buys the most calm."),
        H("Power is a dependency too"),
        P("Networks depend on electricity, and power is easy to forget because it is usually there. A short interruption can restart devices in an order nobody planned. A resolver that comes back before the router, or an access point that boots before its controller, can leave parts of the house in a strange half-connected state."),
        P("A small battery backup on the core devices keeps the most important pieces steady through brief interruptions. Just as useful is knowing the order in which things recover, and checking it once by pulling the plug on purpose."),
        H("Cables and the physical layer"),
        P("Many mysterious network problems are physical. A cable that was bent too sharply, a connector that was never fully seated, a port that negotiates a lower speed. These faults often appear as slowness rather than failure, which makes them harder to suspect."),
        P("Labelling both ends of every cable is one of the cheapest reliability improvements available. When something must be unplugged, the label turns a guess into a decision."),
        Q("Before blaming the software, look at the light on the port."),
        H("Updates and change windows"),
        P("Updates fix problems and sometimes introduce them. Applying them at a calm time, with a way to roll back, keeps a routine update from becoming an evening of troubleshooting. Automatic updates are convenient, but it helps to know when they happen and what they touch."),
        P("Keeping a short change log, even a text file, pays off quickly. When something breaks, the first question is usually what changed. A log answers it in seconds."),
        H("Guests and temporary devices"),
        P("Visitors, borrowed devices, and new gadgets arrive with unknown habits. A separate guest segment lets them connect without joining the trusted part of the network. It also keeps their traffic from complicating troubleshooting elsewhere."),
        P("The same thinking applies to devices that are rarely updated. If a device cannot be kept current, limit what it can reach. Isolation is a reasonable substitute for patching when patching is not possible."),
        H("Practice the recovery"),
        P("Backups of configuration are the recovery plan most people intend to make. Exporting the configuration after each meaningful change takes a minute and saves hours. Store the export somewhere other than the device itself."),
        P("Then practise restoring it once. A backup that has never been restored is a hope, not a plan. The practice also reveals missing passwords, outdated notes, and steps that were assumed rather than written."),
        H("Small systems, large lessons"),
        P("The habits that keep a home network calm are the habits that keep larger systems calm: know the dependencies, limit shared fate, decide failure behaviour in advance, label things, record changes, and practise recovery. The scale changes. The lessons do not.")
      ]
    },
    {
      id: "sample-04", syncBatch: 0,
      title: "Notes on reading code you did not write",
      author_name: "Jonas Feld", author_handle: "jonasfeld",
      published_at: "2026-12-12T09:05:00Z", content_type: "x_article",
      summary: "Reading unfamiliar code is a craft of its own. Start from behaviour, follow data rather than files, and write down what you learn so the next reader inherits your map.",
      takeaways: ["Follow the data, not the directory tree.", "Leave notes where the next reader will look."],
      blocks: [
        P("Most of the code anyone reads was written by someone else, often someone who has left. Yet we spend most of our training learning to write. Reading is treated as a side effect of writing, when it is closer to the main activity."),
        H("Start from behaviour"),
        P("Before opening a file, find the behaviour you care about. A request that arrives, a button that saves, a job that runs at midnight. Starting from behaviour gives you a thread to follow, and threads are easier to hold than maps."),
        P("Then find where that behaviour enters the code. Logs, routes, and tests are good doorways. Tests in particular describe what the author believed mattered, which is useful even when the belief was wrong."),
        H("Follow the data"),
        P("Directory structures reflect how someone once organised their thoughts. Data reflects what the system actually does. Following a record as it is validated, transformed, stored, and read back crosses the boundaries that folders hide."),
        Q("The shape of the data is the most honest documentation a system has."),
        P("When the data changes shape, something important happened. Those moments are worth slowing down for. They often mark the boundary between two ideas that were designed separately."),
        H("Write as you read"),
        P("Keep a running note of what you learn: what a module is for, what surprised you, what you still do not understand. The note does not need to be polished. Its job is to keep your understanding outside your head, where you can check it."),
        P("If the note turns out to be useful, put it where the next reader will look. A short comment at the doorway, a paragraph in the project notes, a test name that says why. Reading code is easier when someone has read it before you and left the lights on."),
        H("Names are clues, not promises"),
        P("Function and variable names are the author's summary of intent. They are often helpful and sometimes stale. A function named validate may also normalise, log, and write. Treat names as clues to verify, not as promises to trust."),
        P("When a name and a behaviour disagree, note it. The disagreement is often where a change was made in a hurry, and it can explain other oddities nearby."),
        H("Use the history"),
        P("Version history tells the story that the current code cannot. A confusing branch may have been added to fix a specific bug. The commit message, the linked issue, or the surrounding change can explain why the code looks the way it does."),
        Q("Before removing something strange, find out why it was added."),
        P("This does not mean every oddity must stay. It means removal should be informed. Chesterton's fence applies to code as much as to fences."),
        H("Run it"),
        P("Reading is easier when the code is running. A debugger, a few log lines, or a small script that calls the function can confirm what a paragraph of code actually does. Watching values change turns guesses into observations."),
        P("If the system is hard to run, that is itself a finding. Note what made it hard. The next person will thank you, and the difficulty may be worth fixing."),
        H("Know when to stop"),
        P("It is possible to read too much. If the goal is to change one behaviour, you do not need to understand the entire system. Understand the path you will touch, the data it depends on, and the things that depend on it."),
        P("Set a boundary for the reading, and write down what lies beyond it. Knowing what you have chosen not to read is part of reading well."),
        H("Leave a map"),
        P("The best outcome of reading unfamiliar code is that the next reading is easier. A short map, a diagram, or a few well-placed notes turns private understanding into shared understanding. That is the craft: not just to understand, but to make understanding easier for whoever comes next.")
      ]
    },
    {
      id: "sample-05", syncBatch: 0,
      title: "A small ritual for finishing drafts",
      author_name: "Leah Okonkwo", author_handle: "leahwrites",
      published_at: "2026-12-09T19:20:00Z", content_type: "long_post",
      blocks: [
        P("Finishing is a different skill from starting. Starting runs on excitement. Finishing runs on a willingness to see the work as it is and decide that it is enough for now."),
        P("My ritual is small. I read the draft aloud once, slowly, and mark only the places where I stumble. I fix those and nothing else. Then I write one sentence at the top that says what the piece is trying to do."),
        P("If the draft does that thing, it is finished. If it does not, I know exactly what the next pass is for. Either way, the decision is no longer a feeling."),
        P("It helps to separate finishing from polishing. Polishing can continue forever, because there is always a sentence that could be slightly better. Finishing asks a narrower question: does this do what it set out to do?"),
        P("A deadline helps, but a ritual helps more, because it works even when nobody is waiting. The ritual gives the end of the work a shape. Read, mark, fix, decide."),
        P("Some drafts are not ready, and the ritual will tell you that too. The sentence at the top will not match what the draft does. That mismatch is useful. It turns a vague dissatisfaction into a specific next step."),
        P("Over time the ritual becomes quicker. You learn which stumbles are real and which are just unfamiliar phrasing. You learn to trust the decision. And finishing, which once felt like giving up, starts to feel like the natural end of the work.")
      ]
    },
    {
      id: "sample-06", syncBatch: 0,
      title: "Context windows are a memory hierarchy in disguise",
      author_name: "Samira Holt", author_handle: "samira_systems",
      published_at: "2026-12-06T14:00:00Z", content_type: "x_article",
      summary: "Treating a model's context window like a cache clarifies design choices: what to keep close, what to retrieve, and what to summarise. The old rules of locality and eviction still apply.",
      takeaways: ["Keep the working set small and relevant.", "Retrieval and summarisation are eviction policies."],
      blocks: [
        P("When a new abstraction arrives, it helps to ask which old abstraction it resembles. For long-context models, the useful comparison is the memory hierarchy: registers, caches, main memory, and disk, each larger and slower than the last."),
        H("The working set"),
        P("A program runs well when its working set fits in cache. A model reasons well when the relevant facts sit in its context, close to the question. Filling the window with everything available is like loading the whole disk into memory because some of it might be useful."),
        P("The practical question is not how much can fit, but what deserves to be close. Instructions that always apply, the current task, and the few facts the task depends on. Everything else can be fetched when needed."),
        H("Retrieval as a cache miss"),
        P("Retrieval systems exist to handle misses. When the context does not contain what is needed, a search brings it in. Like any cache fill, the quality depends on fetching the right thing, and fetching too much is its own kind of miss."),
        Q("A bigger window does not remove the need to choose. It only delays the moment you notice you did not."),
        H("Summarisation as eviction"),
        P("Long sessions eventually exceed any window. Summarisation decides what survives. It is an eviction policy, and like all eviction policies it encodes a guess about what will matter later. Making that guess explicit, and keeping the original text somewhere retrievable, keeps the guess from becoming a loss."),
        H("Locality still wins"),
        P("The oldest lesson in memory systems is locality: things used together should be stored together. In prompts, that means placing related instructions and facts near each other, and keeping the question close to the evidence. The hardware changed. The habit of arranging information for the reader did not."),
        H("Capacity is not attention"),
        P("A larger context window increases capacity, but capacity is not the same as attention. As more text is added, the relevant parts can become harder to distinguish from the irrelevant ones. The window holds more, but the task still depends on what is actually used."),
        P("This mirrors caches. A larger cache helps only if the working set benefits from it. If the extra space fills with data that is never needed, the benefit is small and the cost of managing it grows."),
        H("Placement matters"),
        P("Studies of long inputs often find that information near the beginning and the end is used more reliably than information in the middle. Whether or not that holds for every model, it is a reminder that placement is part of design."),
        Q("Putting the right thing in context is only half the job. Putting it where it will be used is the other half."),
        P("A practical habit is to restate the task near the end of a long context, after the supporting material. The question then sits close to where the answer begins."),
        H("Chunking and structure"),
        P("Memory systems use structure to make retrieval efficient: pages, lines, indexes. Long contexts benefit from structure too. Headings, labels, and clear boundaries help separate instructions from evidence and evidence from examples."),
        P("Structure also helps summarisation. When a session is condensed, clearly separated sections are easier to summarise faithfully than a single undifferentiated stream."),
        H("Measuring what matters"),
        P("The right measure is not how much fits, but how often the needed information is present and used correctly. Evaluating tasks that require finding a specific fact among distractions reveals more than measuring maximum length."),
        P("Those evaluations also reveal when retrieval is better than inclusion. Sometimes the best way to use a large window is to leave most of it empty."),
        H("Old rules, new machines"),
        P("Thinking of context as a memory hierarchy does not explain everything about models. It does provide a vocabulary for decisions: working set, miss, fill, eviction, locality. That vocabulary has guided system design for decades, and it remains useful when the memory belongs to a model.")
      ]
    },
    {
      id: "sample-07", syncBatch: 0,
      title: "Sleep is the training session you skip by accident",
      author_name: "Dr. Evan Price", author_handle: "evanprice_sleep",
      published_at: "2026-12-03T07:40:00Z", content_type: "long_post",
      blocks: [
        P("Training plans are written in workouts, but adaptation happens between them. Sleep is where most of that adaptation is organised, and it is the session most often shortened without anyone deciding to shorten it."),
        P("The effects show up in places athletes track closely. Reaction time, perceived effort, and the willingness to start a hard interval all shift after a short night. The legs may feel fine while the judgement that paces them does not."),
        P("Consistency matters more than perfection. A regular bedtime on most nights does more than an occasional long sleep after a week of short ones. Treat the hour before bed as part of the plan, not as leftover time."),
        P("If a week has to give somewhere, it is often better to shorten a workout than to shorten sleep. The workout is one stimulus. Sleep is the process that turns stimuli into fitness."),
        P("Evening light and late caffeine are common culprits, but so is the schedule itself. A hard session late in the evening can leave the body alert well past bedtime. Moving intense work earlier, when possible, makes the wind-down easier."),
        P("Travel, stress, and a warm bedroom all chip away at sleep quality without changing the hours in bed. A cool, dark room and a short routine before sleep are simple, and they work because they are repeatable."),
        P("If sleep is persistently poor, it is worth treating as a training problem worth solving rather than a personal failing. Track it lightly, notice patterns, and adjust one thing at a time. The gains often show up first as better mood and steadier effort, and later as better results.")
      ]
    },
    {
      id: "sample-08", syncBatch: 0,
      title: "Latency budgets: designing for the slowest hop",
      author_name: "Mara Ellison", author_handle: "maraellison",
      published_at: "2026-11-29T15:15:00Z", content_type: "x_article",
      summary: "A latency budget assigns every hop a share of the time a user is willing to wait. It turns vague performance goals into decisions about where to spend effort, and it exposes the slowest hop early.",
      takeaways: ["Give every hop a number before building.", "Measure the tail, because users remember the slow requests."],
      blocks: [
        P("Performance conversations often begin with an average and end with a shrug. A latency budget begins somewhere more useful: the total time a person is willing to wait, divided among the hops their request must cross."),
        H("Start from the person"),
        P("Decide what the experience should feel like. A tap that responds instantly, a page that settles within a second, a report that can take a little longer. That total is the budget. Everything else is an allocation."),
        P("Then list the hops: the network to the edge, the edge to the service, the service to its dependencies, and the rendering on the device. Give each one a share. The shares do not need to be perfect. They need to exist."),
        H("The slowest hop sets the tone"),
        P("Optimising a fast hop feels productive and changes little. The slowest hop dominates the experience, and it is often the one nobody owns. A budget makes that hop visible because its share is the one most often exceeded."),
        Q("You cannot manage a budget you have not written down."),
        H("Averages hide the story"),
        P("Users do not experience averages. They experience individual requests, and they remember the slow ones. Measuring the tail, the slowest few percent, shows whether the budget holds when caches are cold, networks are busy, or a dependency hesitates."),
        L("Write the total budget at the top of the design."),
        L("Assign each hop a share and an owner."),
        L("Review the tail, not just the median, every week."),
        H("Budgets are agreements"),
        P("A latency budget is less a technical artefact than an agreement between the people who build each hop. When everyone knows their share, trade-offs become concrete. When nobody does, performance becomes a surprise discovered by users."),
        H("Budgets across teams"),
        P("When different teams own different hops, a budget becomes a shared contract. The team at the edge knows how much time it may spend, and the team behind a dependency knows what is expected of it. Without that contract, each team optimises locally and the total drifts."),
        P("Contracts work best when they are visible. A simple table in the design document, listing each hop, its share, and its owner, prevents the budget from living only in one person's head."),
        H("The device is a hop"),
        P("It is tempting to count only the server side. But the device renders the result, and on slower hardware or weaker networks that rendering can take a meaningful share of the budget. Including the device keeps the budget honest about what the person actually experiences."),
        Q("The request is not finished when the server responds. It is finished when the person sees the result."),
        H("Cold and warm paths"),
        P("A budget should distinguish cold and warm paths. A warm cache may meet the budget easily, while a cold start exceeds it. If cold paths are common, such as the first visit of the day, they deserve their own numbers."),
        P("Designing for the cold path often improves the warm path as well. Reducing work, reducing round trips, and reducing payload size help both."),
        H("Round trips"),
        P("Many latency problems are round-trip problems. A sequence of dependent calls adds each hop's time in series. Combining calls, fetching in parallel, or moving work closer to the data can remove whole round trips."),
        P("Counting round trips early, before code exists, is one of the simplest ways to protect a budget."),
        H("When the budget is exceeded"),
        P("Exceeding a budget is not a failure of discipline. It is information. It shows where the design assumed something that is not true. The response might be to optimise the hop, to renegotiate its share, or to change the experience so the wait feels shorter."),
        P("What matters is that the decision is deliberate. A budget turns performance from a vague hope into a set of choices that can be discussed, measured, and revisited."),
        H("A habit worth keeping"),
        P("Teams that keep latency budgets tend to talk about performance earlier and more calmly. The numbers give everyone a reference point. Over time, the habit produces systems that feel responsive not because of a heroic optimisation, but because every hop knew its share.")
      ]
    },
    {
      id: "sample-09", syncBatch: 1,
      title: "Agents need boring infrastructure too",
      author_name: "Samira Holt", author_handle: "samira_systems",
      published_at: "2026-12-24T17:25:00Z", content_type: "x_article",
      summary: "Autonomous agents amplify whatever sits beneath them. Queues, permissions, logs, and reversible actions matter more when the caller is software that does not get tired or embarrassed.",
      takeaways: ["Make every agent action attributable and reversible.", "Limit blast radius with narrow permissions."],
      blocks: [
        P("The conversation about agents tends to focus on reasoning: how well a model plans, how long it can stay on task, how gracefully it recovers from a wrong turn. The quieter question is what happens when the plan touches real systems."),
        H("Software that does not get tired"),
        P("A person using a tool pauses, notices something odd, and asks a colleague. An agent may not. It can repeat an action hundreds of times, quickly, with complete confidence. Whatever sits beneath it must assume that enthusiasm."),
        P("That is why the unglamorous parts matter more, not less. Rate limits, queues, and idempotent operations are how systems absorb enthusiasm without breaking."),
        H("Permissions as blast radius"),
        P("An agent should hold the narrowest permission that lets it finish the task. Read access where reading is enough. A single project where one project is enough. Broad credentials are convenient for demos and expensive in incidents."),
        Q("Give an agent the keys to the room it needs, not the building."),
        H("Logs that explain intent"),
        P("When something goes wrong, the useful log says not only what happened but why the agent believed it should happen. Recording the instruction, the plan, and the action together turns an investigation into reading rather than guessing."),
        H("Reversibility first"),
        P("Prefer actions that can be undone. Drafts instead of sends, proposals instead of changes, staging instead of production. Reversibility lets agents be useful while they are still learning to be careful."),
        P("None of this is new. It is the same boring infrastructure that made earlier automation safe. Agents simply raise the stakes of getting it right."),
        H("Queues as patience"),
        P("A queue lets work wait instead of colliding. For agents, queues smooth bursts of activity and make load predictable for the systems behind them. They also create a natural place to pause, inspect, or cancel work before it happens."),
        P("Without a queue, an eager agent can overwhelm a dependency that was sized for human pace. With one, the dependency sees a steady flow."),
        H("Idempotency"),
        P("Agents retry. Networks fail, responses time out, and the safe response is often to try again. If an action is not idempotent, a retry can duplicate it: two orders, two messages, two charges."),
        Q("Assume every action will be attempted twice."),
        P("Designing actions so that repeating them has the same effect as doing them once is an old practice. It becomes essential when the caller is tireless."),
        H("Human checkpoints"),
        P("Not every action needs approval, but some do. Sending a message externally, deleting data, or spending money are good candidates for a checkpoint. The checkpoint should be easy to review, with the proposed action and its reason shown plainly."),
        P("Too many checkpoints make the agent useless. Too few make it risky. Choosing where to place them is a design decision worth making explicitly."),
        H("Sandboxes"),
        P("A sandbox lets an agent work without touching production. It can draft, test, and fail safely. When the result is good, a separate step promotes it. This separation keeps experimentation cheap."),
        H("Observability for autonomy"),
        P("Traditional monitoring watches services. Agent systems also need to watch decisions. How often does the agent retry, abandon a plan, or ask for help? These signals reveal whether the agent is working well or struggling quietly."),
        P("Good observability turns autonomy into something that can be trusted gradually, based on evidence."),
        H("The boring foundation"),
        P("Agents will keep improving at reasoning. The systems beneath them will keep needing the same qualities: narrow permissions, clear logs, reversible actions, and limits on enthusiasm. Boring infrastructure is what lets ambitious agents be trusted with real work.")
      ]
    },
    {
      id: "sample-10", syncBatch: 1,
      title: "The last mile of a bike fit",
      author_name: "Theo Nakamura", author_handle: "theo_endurance",
      published_at: "2026-12-26T12:00:00Z", content_type: "post",
      blocks: [
        P("A good bike fit gets you close. The last mile is personal and takes a few rides. Small changes, a few millimetres at a time, made one at a time, tell you more than any single measurement."),
        P("Pay attention to hands and neck before knees. Discomfort there often means the front of the bike is asking too much, and fixing it can make everything behind it feel better."),
        P("Write down each change and how the next ride felt. Memory is generous to the most recent adjustment and forgets the one that actually helped."),
        P("Saddle height is the adjustment most riders chase, but small changes in saddle fore and aft can matter just as much for comfort on longer rides. Move it a few millimetres, ride for a week, and compare notes."),
        P("Cleat position is another quiet factor. A cleat set slightly off can cause knee discomfort that seems unrelated to the feet. If one knee complains and the other does not, look down before looking up."),
        P("Finally, remember that fit changes with fitness and flexibility. A position that felt perfect in spring may feel cramped after a winter off the bike. Revisit it gently rather than starting over.")
      ]
    }
  ];

  /* ------------------------------------------------------------ Store */
  function loadStore() {
    try {
      var raw = localStorage.getItem(STORE_KEY);
      if (raw) return JSON.parse(raw);
    } catch (e) {}
    return null;
  }
  function saveStore(s) {
    try { localStorage.setItem(STORE_KEY, JSON.stringify(s)); } catch (e) {}
  }
  var PROGRESS_KEY = STORE_KEY + ".progress";
  function loadProgress() {
    try { return JSON.parse(localStorage.getItem(PROGRESS_KEY) || "null"); } catch (e) { return null; }
  }
  var progressTimer = 0;
  function saveProgressStore(immediate) {
    function write() {
      progressTimer = 0;
      try { localStorage.setItem(PROGRESS_KEY, JSON.stringify(store.progress)); } catch (e) {}
    }
    if (immediate) {
      if (progressTimer) { clearTimeout(progressTimer); progressTimer = 0; }
      write();
      return;
    }
    if (progressTimer) return;
    progressTimer = setTimeout(write, 1000);
  }
  var store = loadStore() || {};
  store.progress = store.progress || {};
  var savedProgress = loadProgress();
  if (savedProgress && typeof savedProgress === "object") {
    store.progress = Object.assign({}, store.progress, savedProgress);
  }
  store.syncedBatches = store.syncedBatches || [];
  store.lastSyncAt = store.lastSyncAt || null;
  store.liveCache = store.liveCache || {};

  // Sample reading history so the History view shows a lived-in picture.
  // Clearly part of SAMPLE DATA; never applied in live mode.
  var SAMPLE_HISTORY = {
    "sample-05": { status: "done", scroll_progress: 1, scroll_y: 0, completed_reason: "finished", completed_at: "2026-11-12T02:10:00Z" },
    "sample-07": { status: "done", scroll_progress: 1, scroll_y: 0, completed_reason: "marked_done", completed_at: "2026-11-26T01:40:00Z" },
    "sample-02": { status: "done", scroll_progress: 1, scroll_y: 0, completed_reason: "finished", completed_at: "2026-12-09T03:05:00Z" },
    "sample-04": { status: "reading", scroll_progress: 0.42, scroll_y: 0, paragraph_index: 6, started_at: "2026-12-20T01:15:00Z" }
  };
  if (!store.sampleHistorySeeded) {
    Object.keys(SAMPLE_HISTORY).forEach(function (id) {
      if (!store.progress[id]) store.progress[id] = SAMPLE_HISTORY[id];
    });
    store.sampleHistorySeeded = true;
    saveStore(store);
  }

  var mode = "mock";
  var base = null;
  var listeners = [];

  function words(blocks) {
    return (blocks || []).reduce(function (n, b) { return n + String(b.text || "").split(/\s+/).filter(Boolean).length; }, 0);
  }

  function normaliseSample(a) {
    var wc = words(a.blocks);
    var rt = SAMPLE_MINUTES[a.id] || Math.max(1, Math.ceil(wc / WPM));
    return {
      id: a.id,
      title: a.title,
      author_name: a.author_name,
      author_handle: a.author_handle,
      published_at: a.published_at,
      content_type: a.content_type,
      word_count: wc,
      read_time_min: rt,
      needs_summary_popup: rt >= LONG_MINUTES,
      short_summary: a.summary || null,
      takeaways: a.takeaways || [],
      blocks: a.blocks,
      source_url: "https://x.com/" + a.author_handle,
      syncBatch: a.syncBatch
    };
  }

  function ts(v) { var t = Date.parse(v || ""); return isNaN(t) ? 0 : t; }
  function applyLocal(article) {
    var p = store.progress[article.id];
    var out = Object.assign({}, article);
    var serverTs = ts(article.last_read_at || article.updated_at);
    var localTs = p ? ts(p.updated_at) : 0;
    var useLocal = p && localTs >= serverTs;
    out.scroll_progress = useLocal ? p.scroll_progress || 0 : (article.scroll_progress || 0);
    out.scroll_y = useLocal ? p.scroll_y || 0 : (article.scroll_y || 0);
    out.paragraph_index = useLocal ? p.paragraph_index || 0 : (article.paragraph_index || 0);
    out.status = useLocal && p.status ? p.status : (article.status || "unread");
    out.completed_reason = useLocal && p.completed_reason !== undefined ? p.completed_reason : (article.completed_reason || null);
    out.completed_at = useLocal && p.completed_at !== undefined ? p.completed_at : (article.completed_at || null);
    out.started_at = p ? p.started_at || null : null;
    out.last_read_at = useLocal ? (p.updated_at || article.last_read_at) : (article.last_read_at || null);
    out.pinned = !!(article.pinned || (p && p.pinned));
    out.dismissed = article.dismissed != null ? !!article.dismissed : !!(p && p.dismissed);
    out.snoozed_until = article.snoozed_until || (p && p.snoozed_until) || null;
    if (out.read_time_min == null) out.read_time_min = Math.max(1, Math.ceil((out.word_count || 0) / WPM));
    if (out.needs_summary_popup == null) out.needs_summary_popup = out.read_time_min >= LONG_MINUTES;
    else if (mode === "mock") out.needs_summary_popup = out.read_time_min >= LONG_MINUTES;
    return out;
  }

  function recordLocal(id, patch) {
    var prev = store.progress[id] || {};
    store.progress[id] = Object.assign({}, prev, patch, { updated_at: new Date().toISOString() });
    saveProgressStore(!!(patch && (patch.status === "done" || patch.status === "reading" || patch.completed_at)));
    return store.progress[id];
  }

  /* ------------------------------------------------------------ HTTP */
  function request(path, opts) {
    opts = opts || {};
    var init = { method: opts.method || "GET", headers: { Accept: "application/json" }, credentials: "include" };
    try { var tok = localStorage.getItem("folio_api_token"); if (tok) init.headers.Authorization = "Bearer " + tok; } catch (e) {}
    if (opts.body) { init.headers["Content-Type"] = "application/json"; init.body = JSON.stringify(opts.body); }
    return fetch(base + path, init).then(function (r) {
      return r.json().catch(function () { return null; }).then(function (j) {
        if (r.status === 401) {
          try {
            var entered = window.prompt("Folio API token");
            if (entered) {
              var tok = entered.trim();
              try { localStorage.setItem("folio_api_token", tok); } catch (e) {}
              return fetch(base + "/session", { method: "POST", credentials: "include", headers: { Authorization: "Bearer " + tok, Accept: "application/json" } }).then(function () {
                try { localStorage.removeItem("folio_api_token"); } catch (e) {}
                return request(path, opts);
              });
            }
            var cancel = new Error("API token required");
            cancel.status = 401;
            cancel.cancelled = true;
            throw cancel;
          } catch (e) {}
        }
        if (!r.ok) { var err = new Error((j && j.error && j.error.message) || ("HTTP " + r.status)); err.status = r.status; throw err; }
        return j;
      });
    });
  }

  function emit() { listeners.forEach(function (fn) { try { fn(); } catch (e) {} }); }

  /* ------------------------------------------------------------ Public API */
  var api = {
    LONG_MINUTES: LONG_MINUTES,
    get mode() { return mode; },
    get isSample() { return mode === "mock"; },
    get lastSyncAt() { return store.lastSyncAt; },
    onChange: function (fn) { listeners.push(fn); },

    init: function () {
      var probe = window.__folioProbe || Promise.resolve(null);
      return probe.then(function (res) {
        if (res && res.base) { mode = "live"; base = res.base; }
        else if (store.liveCache && Object.keys(store.liveCache).length) { mode = "live"; base = "/api"; }
        else { mode = "mock"; }
        return mode;
      });
    },

    /** Returns all articles with local reading state applied. */
    list: function () {
      if (mode === "live") {
        return request("/articles?status=all&sort=published_at&order=desc&limit=500").then(function (j) {
          var items = (j && j.items) || [];
          items.forEach(function (it) { store.liveCache[it.id] = Object.assign({}, store.liveCache[it.id] || {}, it); });
          saveStore(store);
          return items.map(applyLocal);
        }).catch(function (err) {
          if (err && err.status === 401) throw err;
          // Offline: serve the last good copy.
          return Object.keys(store.liveCache).map(function (k) { return applyLocal(store.liveCache[k]); });
        });
      }
      var items = SAMPLE.filter(function (a) { return a.syncBatch === 0 || store.syncedBatches.indexOf(a.syncBatch) !== -1; })
        .map(normaliseSample).map(applyLocal);
      return Promise.resolve(items);
    },

    /** Server sync timestamp (GET /api/health -> last_synced_at). Resolves null if unavailable. */
    syncStatus: function () {
      if (mode !== "live") return Promise.resolve(null);
      return request("/health").then(function (j) {
        if (j && j.last_synced_at) { store.lastSyncAt = j.last_synced_at; saveStore(store); }
        return j && j.last_synced_at !== undefined ? j.last_synced_at : null;
      }).catch(function () { return undefined; });
    },

    /** Full article with blocks. */
    get: function (id) {
      if (mode === "live") {
        return request("/articles/" + encodeURIComponent(id)).then(function (j) {
          store.liveCache[id] = Object.assign({}, store.liveCache[id] || {}, j);
          saveStore(store);
          return applyLocal(j);
        }).catch(function () {
          var c = store.liveCache[id];
          if (c) return applyLocal(c);
          throw new Error("Article unavailable offline");
        });
      }
      var found = SAMPLE.filter(function (a) { return a.id === id; })[0];
      if (!found) return Promise.reject(new Error("Not found"));
      return Promise.resolve(applyLocal(normaliseSample(found)));
    },

    /** Pull new bookmarks. Mock mode releases the next sample batch (2 fresh articles). */
    /**
     * Pull new bookmarks. Mock mode releases the next sample batch (2 fresh articles).
     * opts.local = true forces a local sync (POST /api/sync?local=1) and never fires the
     * on-demand X webhook; used for the quiet refresh on open.
     * In webhook mode the backend answers { mode: "webhook", triggered, cooldown, last_synced_at }.
     */
    sync: function (opts) {
      opts = opts || {};
      var started = new Date().toISOString();
      if (mode === "live") {
        return request("/sync" + (opts.local ? "?local=1" : ""), { method: "POST", body: { full: false } }).then(function (j) {
          if (j && j.mode === "webhook") {
            return {
              mode: "webhook",
              triggered: !!j.triggered,
              cooldown: !!j.cooldown,
              retryAfterSec: j.retry_after_sec || 0,
              lastSyncedAt: j.last_synced_at || null,
              added: 0,
              syncedAt: store.lastSyncAt
            };
          }
          store.lastSyncAt = (j && j.finished_at) || new Date().toISOString();
          saveStore(store);
          return { added: (j && j.added) || 0, syncedAt: store.lastSyncAt };
        });
      }
      return new Promise(function (resolve) { setTimeout(resolve, 650); }).then(function () {
        var pending = SAMPLE.filter(function (a) { return a.syncBatch > 0 && store.syncedBatches.indexOf(a.syncBatch) === -1; });
        var batch = pending.length ? pending[0].syncBatch : null;
        var added = 0;
        if (batch != null) {
          store.syncedBatches.push(batch);
          added = pending.filter(function (a) { return a.syncBatch === batch; }).length;
        }
        store.lastSyncAt = started;
        saveStore(store);
        return { added: added, syncedAt: store.lastSyncAt };
      });
    },

    /** Persist scroll position. Local first, then PATCH /api/articles/{id}/progress. */
    saveProgress: function (id, p) {
      var prev = store.progress[id] || {};
      var patch = {
        scroll_progress: Math.max(0, Math.min(1, p.scroll_progress || 0)),
        scroll_y: Math.max(0, Math.round(p.scroll_y || 0)),
        paragraph_index: Math.max(0, p.paragraph_index || 0)
      };
      if (prev.status !== "done" && (patch.scroll_progress > 0 || prev.status === "reading")) {
        patch.status = "reading";
        if (!prev.started_at) patch.started_at = new Date().toISOString();
      }
      recordLocal(id, patch);
      if (mode === "live") {
        var body = Object.assign({}, patch, { updated_at: store.progress[id].updated_at });
        return request("/articles/" + encodeURIComponent(id) + "/progress", { method: "PATCH", body: body }).then(function (j) {
          if (j && j.last_read_at) recordLocal(id, { updated_at: j.last_read_at, scroll_progress: j.scroll_progress, status: j.status });
          return j;
        }).catch(function (err) {
          if (err && err.status === 401) throw err;
          store.pending = store.pending || [];
          store.pending.push({ id: id, body: body });
          saveStore(store);
          return null;
        });
      }
      return Promise.resolve(null);
    },

    markDone: function (id, reason) {
      var prev = store.progress[id] || {};
      var snapshot = Object.assign({}, prev);
      recordLocal(id, { status: "done", completed_reason: reason || "marked_done", completed_at: new Date().toISOString() });
      var remote = mode === "live"
        ? request("/articles/" + encodeURIComponent(id) + "/done", { method: "POST", body: { reason: reason || "marked_done" } }).catch(function (err) { if (err && err.status === 401) throw err; return null; })
        : Promise.resolve(null);
      return remote.then(function () { return snapshot; });
    },

    /** Undo / return to queue. Restores the prior local state. */
    reopen: function (id, snapshot) {
      if (snapshot) {
        store.progress[id] = snapshot;
        saveStore(store);
        saveProgressStore(true);
      } else {
        var prev = store.progress[id] || {};
        recordLocal(id, { status: (prev.scroll_progress || 0) > 0 ? "reading" : "unread", completed_reason: null, completed_at: null });
      }
      if (mode === "live") {
        return request("/articles/" + encodeURIComponent(id) + "/reopen", { method: "POST" }).catch(function (err) { if (err && err.status === 401) throw err; return null; });
      }
      return Promise.resolve(null);
    },

    flushPending: function () {
      if (mode !== "live" || !store.pending || !store.pending.length) return Promise.resolve();
      var jobs = store.pending.splice(0, store.pending.length);
      saveStore(store);
      return jobs.reduce(function (p, job) {
        return p.then(function () {
          return request("/articles/" + encodeURIComponent(job.id) + "/progress", { method: "PATCH", body: job.body }).catch(function () {
            store.pending.push(job);
          });
        });
      }, Promise.resolve()).then(function () { saveStore(store); });
    },

    setQueue: function (id, patch) {
      recordLocal(id, patch);
      if (mode === "live") {
        return request("/articles/" + encodeURIComponent(id) + "/queue", { method: "PATCH", body: patch });
      }
      return Promise.resolve(store.progress[id]);
    },

    importUrl: function (url) {
      if (mode !== "live") return Promise.reject(new Error("Import needs the Folio server"));
      return request("/articles/import", { method: "POST", body: { url: url } });
    },

    mediaUrl: function (url) {
      if (!url) return "";
      if (mode !== "live") return url;
      if (!/^https?:\/\//i.test(url)) return "";
      return base + "/media?url=" + encodeURIComponent(url);
    },

    prefetchUnread: function (items) {
      if (mode !== "live") return Promise.resolve();
      var unread = (items || []).filter(function (a) { return a.status === "unread"; }).slice(0, 12);
      return unread.reduce(function (p, a) {
        return p.then(function () { return api.get(a.id).catch(function () { return null; }); });
      }, Promise.resolve());
    },

    _emit: emit
  };

  window.FolioAPI = api;
})();
