// P0-T8b3b : `recovery::replace` n'accepte pas un simple `AgentId`, et la preuve `NewAgent` ne se copie pas.
use domain::AgentId;
use store::agents::NewAgent;
use store::recovery::CodesOwner;

fn from_request(agent: AgentId) -> CodesOwner<'static> {
    CodesOwner::NewAgent(agent)
}

fn twice(new: &NewAgent) -> NewAgent {
    new.clone()
}

fn main() {}
